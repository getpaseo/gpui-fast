//! Inline storage sizing and in-place reuse for [`crate::window::HitTest`].
//!
//! Deeply nested component trees commonly produce 37–66 overlapping hitboxes
//! under a single cursor point. Keeping inline capacity at 64 avoids heap
//! allocations for stack-local hit tests up to 64 hits, while [`hit_test_into`]
//! reuses [`crate::Window::mouse_hit_test`]'s backing buffer in place so deeper
//! stacks never reallocate or copy on subsequent frames or pointer events.

use crate::{
    HitboxBehavior, HitboxId, Pixels, Point,
    window::{Frame, HitTest},
};
use smallvec::SmallVec;

pub(crate) const INLINE_CAPACITY: usize = 64;

pub(crate) type HitTestIds = SmallVec<[HitboxId; INLINE_CAPACITY]>;

/// Performs a hit test against `frame` at `position`, writing into `hit_test`
/// in place so any existing heap capacity is reused across calls without moving
/// `HitTest` by value.
pub(crate) fn hit_test_into(frame: &Frame, position: Point<Pixels>, hit_test: &mut HitTest) {
    if crate::fast::composition::hit_test_into(frame, position, hit_test) {
        return;
    }
    hit_test.ids.clear();
    let mut set_hover_hitbox_count = false;
    for hitbox in frame.hitboxes.iter().rev() {
        let bounds = hitbox.bounds.intersect(&hitbox.content_mask.bounds);
        let local = match frame.hitbox_transforms.get(&hitbox.id) {
            None => position,
            Some(placement) => {
                let Some(local) = placement.local_position(position) else {
                    continue;
                };
                local
            }
        };
        if bounds.contains(&local) {
            hit_test.ids.push(hitbox.id);
            if !set_hover_hitbox_count && hitbox.behavior == HitboxBehavior::BlockMouseExceptScroll
            {
                hit_test.hover_hitbox_count = hit_test.ids.len();
                set_hover_hitbox_count = true;
            }
            if hitbox.behavior == HitboxBehavior::BlockMouse {
                break;
            }
        }
    }
    if !set_hover_hitbox_count {
        hit_test.hover_hitbox_count = hit_test.ids.len();
    }
}

#[cfg(test)]
mod tests {
    use super::hit_test_into;
    use crate::{
        AppContext as _, Bounds, Context, HitboxBehavior, IntoElement, Render, TestAppContext,
        Window, canvas, point, px, size, window::HitTest,
    };

    struct OverlappingHitboxes(usize);

    impl Render for OverlappingHitboxes {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let count = self.0;
            canvas(
                move |_, window, _| {
                    let bounds = Bounds::new(point(px(0.), px(0.)), size(px(200.), px(200.)));
                    for _ in 0..count {
                        window.insert_hitbox(bounds, HitboxBehavior::Normal);
                    }
                },
                |_, _, _, _| {},
            )
        }
    }

    #[test]
    fn hit_test_does_not_spill_for_64_overlapping_hitboxes() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, _| OverlappingHitboxes(64));
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let hit = window.rendered_frame.hit_test(point(px(50.), px(50.)));
            assert_eq!(hit.ids.len(), 64);
            assert_eq!(hit.hover_hitbox_count, 64);
            assert!(
                !hit.ids.spilled(),
                "HitTest.ids spilled to heap for 64 overlapping hitboxes"
            );
        })
        .unwrap();
    }

    #[test]
    fn hit_test_into_reuses_capacity_above_inline_threshold() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, _| OverlappingHitboxes(100));
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let mut hit = HitTest::default();
            hit_test_into(&window.rendered_frame, point(px(50.), px(50.)), &mut hit);
            assert_eq!(hit.ids.len(), 100);
            assert_eq!(hit.hover_hitbox_count, 100);
            let ptr = hit.ids.as_ptr();
            let capacity = hit.ids.capacity();

            hit_test_into(&window.rendered_frame, point(px(50.), px(50.)), &mut hit);
            assert_eq!(hit.ids.len(), 100);
            assert_eq!(hit.ids.as_ptr(), ptr);
            assert_eq!(hit.ids.capacity(), capacity);
        })
        .unwrap();
    }
}
