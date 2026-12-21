//! The pixel checks of `common/scroll_layers.rs` on the CPU renderer and,
//! where there is one, on the platform's GPU renderer.

#[path = "common/scroll_layers.rs"]
mod scroll_layers;

use gpui::TestAppContext;
use scroll_layers::Subject;

macro_rules! cpu_checks {
    ($($check:ident => $subject:ident),* $(,)?) => {
        mod cpu {
            use super::*;

            $(
                #[gpui::test]
                fn $check(cx: &mut TestAppContext) {
                    scroll_layers::scrolls_like_no_layer(
                        cx,
                        gpui_platform::cpu_test_rendering(),
                        Subject::$subject,
                    );
                }
            )*
        }
    };
}

macro_rules! gpu_checks {
    ($($check:ident => $subject:ident),* $(,)?) => {
        mod gpu {
            use super::*;

            $(
                #[gpui::test]
                fn $check(cx: &mut TestAppContext) {
                    if !matches!(gpui_platform::current_headless_renderer(), Ok(Some(_))) {
                        eprintln!("no GPU renderer here");
                        return;
                    }
                    scroll_layers::scrolls_like_no_layer(
                        cx,
                        gpui_platform::gpu_test_rendering(),
                        Subject::$subject,
                    );
                }
            )*
        }
    };
}

// The CPU renderer draws no effect groups, so only a GPU checks those.
cpu_checks!(
    turned_content => Turned,
    scaled_content => Scaled,
    content_over_turned_content => CoveredTurned,
    filtered_content => Filtered,
    a_path_in_a_rounded_clip => PathInRoundedClip,
    a_filtered_scroll_box => FilteredBox,
    a_dimmed_scroll_box => DimmedBox,
);

gpu_checks!(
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
