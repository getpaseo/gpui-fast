//! The coverage curve Skia applies to glyph masks, so text weighs what Chromium's does.
//!
//! Skia's mask gamma raises coverage for light text and lowers it slightly for
//! dark text, depending on the text colour's luminance quantised to three bits.
//! Core Graphics' own font smoothing thickens strokes by a different amount, so
//! glyphs are rasterised unsmoothed and this curve is applied to the mask.
//! `GAMMA` and `CONTRAST` are fitted to Chromium's output on macOS for dark and
//! light Inter at 13 and 15 points.

use core_graphics::context::CGContext;
use gpui::{Hsla, Rgba};
use std::sync::OnceLock;
#[cfg(any(target_os = "macos", test))]
use std::sync::atomic::{AtomicU8, Ordering};

const GAMMA: f32 = 1.7;
const CONTRAST: f32 = 0.8;
const LEVELS: usize = 8;

/// The level of a glyph whose coverage is left as rasterised.
const UNADJUSTED: u8 = LEVELS as u8;

#[cfg(any(target_os = "macos", test))]
const OVERRIDE_UNSET: u8 = 0;
#[cfg(any(target_os = "macos", test))]
const OVERRIDE_OFF: u8 = 1;
#[cfg(any(target_os = "macos", test))]
const OVERRIDE_ON: u8 = 2;

/// Per-text-system canvas font smoothing override (`None` follows the user's macOS preference).
#[cfg(any(target_os = "macos", test))]
#[derive(Default)]
pub(crate) struct FontSmoothing(AtomicU8);

#[cfg(any(target_os = "macos", test))]
impl FontSmoothing {
    pub(crate) fn set(&self, enabled: Option<bool>) {
        let encoded = match enabled {
            None => OVERRIDE_UNSET,
            Some(false) => OVERRIDE_OFF,
            Some(true) => OVERRIDE_ON,
        };
        self.0.store(encoded, Ordering::Relaxed);
    }

    pub(crate) fn get(&self) -> Option<bool> {
        match self.0.load(Ordering::Relaxed) {
            OVERRIDE_OFF => Some(false),
            OVERRIDE_ON => Some(true),
            _ => None,
        }
    }
}

/// Resolves the glyph coverage level for `color`, applying `override_state`
/// when set and falling back to `platform_default` otherwise.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn dilation(
    override_state: &FontSmoothing,
    color: Hsla,
    platform_default: fn() -> bool,
) -> u8 {
    let smoothing = override_state.get().unwrap_or_else(platform_default);
    level_for_color(color, smoothing)
}

/// The luminance level, 0 to 7, a glyph painted in `color` uses, or the
/// unadjusted level when the user turned font smoothing off.
pub(crate) fn level_for_color(color: Hsla, smoothing: bool) -> u8 {
    if !smoothing {
        return UNADJUSTED;
    }
    let rgba: Rgba = color.into();
    let luminance = 0.2126 * rgba.r + 0.7152 * rgba.g + 0.0722 * rgba.b;
    ((luminance.clamp(0.0, 1.0) * 255.0).round() as u32 >> 5) as u8
}

/// Fills glyphs with plain black and no font smoothing, so the mask holds raw coverage.
pub(crate) fn begin_unsmoothed(cx: &CGContext) {
    cx.set_allows_font_smoothing(false);
    cx.set_should_smooth_fonts(false);
    cx.set_gray_fill_color(0.0, 1.0);
}

/// Raises or lowers the coverage of an alpha-only glyph bitmap.
pub(crate) fn apply(level: u8, mask: &mut [u8]) {
    if level >= UNADJUSTED {
        return;
    }
    let table = &tables()[usize::from(level)];
    for coverage in mask {
        *coverage = table[usize::from(*coverage)];
    }
}

fn tables() -> &'static [[u8; 256]; LEVELS] {
    static TABLES: OnceLock<[[u8; 256]; LEVELS]> = OnceLock::new();
    TABLES.get_or_init(|| std::array::from_fn(|level| table(level as u32)))
}

fn table(level: u32) -> [u8; 256] {
    let source = ((level << 5) | (level << 2) | (level >> 1)) as f32 / 255.0;
    let destination = 1.0 - source;
    let linear_source = source.powf(GAMMA);
    let linear_destination = destination.powf(GAMMA);
    let contrast = CONTRAST * linear_destination;
    std::array::from_fn(|index| {
        let coverage = index as f32 / 255.0;
        if (source - destination).abs() < 1.0 / 256.0 {
            return index as u8;
        }
        let boosted = coverage + (1.0 - coverage) * contrast * coverage;
        let linear = linear_source * boosted + (1.0 - boosted) * linear_destination;
        let out = linear.powf(1.0 / GAMMA);
        let result = (out - destination) / (source - destination);
        (result.clamp(0.0, 1.0) * 255.0).round() as u8
    })
}

#[cfg(test)]
mod tests {
    use super::{
        FontSmoothing, Hsla, LEVELS, Rgba, UNADJUSTED, apply, dilation, level_for_color, tables,
    };

    #[test]
    fn full_and_no_coverage_are_unchanged() {
        for level in 0..LEVELS as u8 {
            let mut mask = [0, 255];
            apply(level, &mut mask);
            assert_eq!(mask, [0, 255], "level {level}");
        }
    }

    #[test]
    fn light_text_gains_coverage_and_dark_text_barely_changes() {
        let mut light = [128];
        apply(7, &mut light);
        let mut dark = [128];
        apply(0, &mut dark);
        assert!(light[0] > 160, "{}", light[0]);
        assert!(dark[0].abs_diff(128) <= 4, "{}", dark[0]);
    }

    #[test]
    fn the_curve_never_decreases() {
        for level in 0..LEVELS {
            let table = &tables()[level];
            assert!(
                table.windows(2).all(|pair| pair[0] <= pair[1]),
                "level {level}"
            );
        }
    }

    #[test]
    fn white_and_near_white_text_share_a_level() {
        let white = Hsla::from(Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        });
        let grey = Hsla::from(Rgba {
            r: 0.95,
            g: 0.95,
            b: 0.95,
            a: 1.0,
        });
        assert_eq!(level_for_color(white, true), 7);
        assert_eq!(level_for_color(grey, true), 7);
        assert_eq!(level_for_color(white, false), UNADJUSTED);
    }

    #[test]
    fn override_controls_dilation_and_resets_to_platform_default() {
        fn default_on() -> bool {
            true
        }
        fn default_off() -> bool {
            false
        }
        fn unreachable_default() -> bool {
            panic!("platform default must not be consulted while overridden");
        }

        let white = Hsla::from(Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        });
        let smoothing = FontSmoothing::default();
        assert_eq!(smoothing.get(), None);
        assert_eq!(dilation(&smoothing, white, default_on), 7);
        assert_eq!(dilation(&smoothing, white, default_off), UNADJUSTED);

        smoothing.set(Some(false));
        assert_eq!(smoothing.get(), Some(false));
        assert_eq!(dilation(&smoothing, white, unreachable_default), UNADJUSTED);

        smoothing.set(Some(true));
        assert_eq!(smoothing.get(), Some(true));
        assert_eq!(dilation(&smoothing, white, unreachable_default), 7);

        smoothing.set(None);
        assert_eq!(smoothing.get(), None);
        assert_eq!(dilation(&smoothing, white, default_on), 7);
        assert_eq!(dilation(&smoothing, white, default_off), UNADJUSTED);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn apple_text_system_toggles_canvas_smoothing_without_cfpreferences() {
        use crate::AppleTextSystem;
        use gpui::{FontRun, PlatformTextSystem, RenderGlyphParams, font, point, px};

        let fonts = AppleTextSystem::new();
        assert_eq!(fonts.font_smoothing(), None);

        let white = Hsla::from(Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        });

        fonts.set_font_smoothing(Some(false));
        assert_eq!(fonts.font_smoothing(), Some(false));
        let unsmoothed_dilation = fonts.glyph_dilation_for_color(white);
        assert_eq!(unsmoothed_dilation, UNADJUSTED);

        fonts.set_font_smoothing(Some(true));
        assert_eq!(fonts.font_smoothing(), Some(true));
        let smoothed_dilation = fonts.glyph_dilation_for_color(white);
        assert_eq!(smoothed_dilation, 7);

        let font_id = fonts.font_id(&font("Helvetica")).unwrap();
        let layout = fonts.layout_line("H", px(14.), &[FontRun { font_id, len: 1 }]);
        let glyph = &layout.runs[0].glyphs[0];
        let base_params = RenderGlyphParams {
            font_id,
            glyph_id: glyph.id,
            font_size: px(14.),
            subpixel_variant: point(0, 0),
            scale_factor: 1.,
            is_emoji: false,
            subpixel_rendering: false,
            dilation: unsmoothed_dilation,
        };
        let bounds = fonts.glyph_raster_bounds(&base_params).unwrap();
        let (_, unsmoothed_bytes) = fonts.rasterize_glyph(&base_params, bounds).unwrap();
        let (_, smoothed_bytes) = fonts
            .rasterize_glyph(
                &RenderGlyphParams {
                    dilation: smoothed_dilation,
                    ..base_params
                },
                bounds,
            )
            .unwrap();
        assert_eq!(unsmoothed_bytes.len(), smoothed_bytes.len());
        assert!(
            unsmoothed_bytes
                .iter()
                .zip(&smoothed_bytes)
                .any(|(&raw, &boosted)| raw < boosted),
            "white text smoothing should boost at least one anti-aliased edge pixel over unsmoothed coverage"
        );

        fonts.set_font_smoothing(None);
        assert_eq!(fonts.font_smoothing(), None);
    }
}
