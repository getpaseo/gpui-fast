//! Inline storage sizing for [`crate::window::HitTest`].
//!
//! Deeply nested component trees commonly produce 37–66 overlapping hitboxes
//! under a single cursor point. Keeping inline capacity at 128 avoids repeated
//! heap reallocations on every `Frame::hit_test` while adding ~1 KiB to the
//! single `HitTest` stored per window.

use crate::HitboxId;
use smallvec::SmallVec;

pub(crate) const INLINE_CAPACITY: usize = 128;

pub(crate) type HitTestIds = SmallVec<[HitboxId; INLINE_CAPACITY]>;

#[cfg(test)]
mod tests {
    use crate::{
        AppContext as _, Bounds, Context, HitboxBehavior, IntoElement, Render, TestAppContext,
        Window, canvas, point, px, size,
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
    fn hit_test_does_not_spill_for_deeply_overlapping_hitboxes() {
        let mut cx = TestAppContext::single();
        let window = cx.add_window(|_, _| OverlappingHitboxes(66));
        cx.update_window(window.into(), |_, window, cx| {
            window.draw(cx).clear(cx);
            let hit = window.rendered_frame.hit_test(point(px(50.), px(50.)));
            assert_eq!(hit.ids.len(), 66);
            assert_eq!(hit.hover_hitbox_count, 66);
            assert!(
                !hit.ids.spilled(),
                "HitTest.ids spilled to heap for 66 overlapping hitboxes"
            );
        })
        .unwrap();
    }
}
