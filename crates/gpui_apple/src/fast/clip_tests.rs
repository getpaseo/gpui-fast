//! The pixel checks of `gpui_cpu_renderer/tests/common/clipping.rs` on the
//! Metal renderer.

#[path = "../../../gpui_cpu_renderer/tests/common/clipping.rs"]
mod clipping;

use std::sync::Arc;

use gpui::{
    NoopTextSystem, PlatformHeadlessRenderer, TestAppContext, TestDispatcher, TestRendering,
};

use crate::metal_renderer::MetalHeadlessRenderer;

macro_rules! checks {
    ($($check:ident),* $(,)?) => {
        $(
            #[test]
            fn $check() {
                let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
                let rendering = TestRendering::new(Arc::new(NoopTextSystem::new()), || {
                    let renderer: Box<dyn PlatformHeadlessRenderer> =
                        Box::new(MetalHeadlessRenderer::new()?);
                    Ok(Some(renderer))
                });
                clipping::$check(&mut cx, rendering);
                cx.quit();
            }
        )*
    };
}

checks!(
    translucent_group_in_a_rounded_clip_is_drawn,
    turned_primitives_stay_inside_their_clip,
    turned_content_is_cut_at_rounded_corners,
    nested_turns_stay_inside_the_outer_clip,
    turned_content_in_a_translucent_group_is_cut_by_its_clip,
    a_path_moved_into_a_rounded_clip_is_drawn,
);
