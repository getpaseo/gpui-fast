//! The pixel checks of `common/clipping.rs` on the CPU renderer and, where
//! there is one, on the platform's GPU renderer.

#[path = "common/clipping.rs"]
mod clipping;

use gpui::TestAppContext;

macro_rules! cpu_checks {
    ($($check:ident),* $(,)?) => {
        mod cpu {
            use super::*;

            $(
                #[gpui::test]
                fn $check(cx: &mut TestAppContext) {
                    clipping::$check(cx, gpui_platform::cpu_test_rendering());
                }
            )*
        }
    };
}

macro_rules! gpu_checks {
    ($($check:ident),* $(,)?) => {
        mod gpu {
            use super::*;

            $(
                #[gpui::test]
                fn $check(cx: &mut TestAppContext) {
                    if !matches!(gpui_platform::current_headless_renderer(), Ok(Some(_))) {
                        eprintln!("no GPU renderer here");
                        return;
                    }
                    clipping::$check(cx, gpui_platform::gpu_test_rendering());
                }
            )*
        }
    };
}

// The CPU renderer draws no effect groups, so only a GPU checks those.
cpu_checks!(
    turned_primitives_stay_inside_their_clip,
    turned_content_is_cut_at_rounded_corners,
    nested_turns_stay_inside_the_outer_clip,
    a_path_moved_into_a_rounded_clip_is_drawn,
);

gpu_checks!(
    translucent_group_in_a_rounded_clip_is_drawn,
    turned_primitives_stay_inside_their_clip,
    turned_content_is_cut_at_rounded_corners,
    nested_turns_stay_inside_the_outer_clip,
    turned_content_in_a_translucent_group_is_cut_by_its_clip,
    a_path_moved_into_a_rounded_clip_is_drawn,
);
