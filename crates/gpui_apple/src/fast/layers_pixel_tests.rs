//! The pixel checks of `gpui_cpu_renderer/tests/common/scroll_layers.rs` on
//! the Metal renderer.

#[path = "../../../gpui_cpu_renderer/tests/common/scroll_layers.rs"]
mod scroll_layers;

use std::sync::Arc;

use gpui::{PlatformHeadlessRenderer, TestAppContext, TestDispatcher, TestRendering};
use scroll_layers::Subject;

use crate::metal_renderer::MetalHeadlessRenderer;

macro_rules! checks {
    ($($check:ident => $subject:ident),* $(,)?) => {
        $(
            #[test]
            fn $check() {
                let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
                let rendering = TestRendering::new(text_system(), || {
                    let renderer: Box<dyn PlatformHeadlessRenderer> =
                        Box::new(MetalHeadlessRenderer::new()?);
                    Ok(Some(renderer))
                });
                scroll_layers::scrolls_like_no_layer(&mut cx, rendering, Subject::$subject);
                cx.quit();
            }
        )*
    };
}

#[cfg(feature = "font-kit")]
fn text_system() -> Arc<dyn gpui::PlatformTextSystem> {
    Arc::new(crate::AppleTextSystem::new())
}

#[cfg(not(feature = "font-kit"))]
fn text_system() -> Arc<dyn gpui::PlatformTextSystem> {
    Arc::new(gpui::NoopTextSystem::new())
}

checks!(
    turned_content => Turned,
    scaled_content => Scaled,
    content_over_turned_content => CoveredTurned,
    filtered_content => Filtered,
    a_faded_group => FadedGroup,
    a_blended_group => BlendedGroup,
    a_blurred_group => BlurredGroup,
    a_shadowed_group => ShadowedGroup,
    a_masked_group => MaskedGroup,
    a_path_in_a_rounded_clip => PathInRoundedClip,
    a_group_of_turned_content_in_a_rounded_clip => NestedInRoundedClip,
    a_filtered_scroll_box => FilteredBox,
    a_filtered_scroll_box_with_a_group => FilteredBoxWithGroup,
    a_dimmed_scroll_box => DimmedBox,
);
