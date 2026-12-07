//! Tests for the canvas-only font smoothing override API.

use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};

use parking_lot::Mutex;

use crate::{
    AppContext as _, Bounds, Context, DevicePixels, Font, FontId, FontMetrics, FontRun, GlyphId,
    Hsla, IntoElement, LineLayout, NoopTextSystem, ParentElement as _, Pixels, PlatformTextSystem,
    Render, RenderGlyphParams, Result, Size, Styled as _, TestAppContext, TextRenderingMode,
    TextSystem, Window, div, point, size, white,
};

const UNSET: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;

const UNSMOOTHED_DILATION: u8 = 8;
const SMOOTHED_DILATION: u8 = 7;

struct RecordingTextSystem {
    platform_default: AtomicBool,
    override_state: AtomicU8,
    rasterized: Mutex<Vec<RenderGlyphParams>>,
}

impl RecordingTextSystem {
    fn new(platform_default: bool) -> Self {
        Self {
            platform_default: AtomicBool::new(platform_default),
            override_state: AtomicU8::new(UNSET),
            rasterized: Mutex::new(Vec::new()),
        }
    }

    fn take_rasterized(&self) -> Vec<RenderGlyphParams> {
        std::mem::take(&mut *self.rasterized.lock())
    }
}

impl PlatformTextSystem for RecordingTextSystem {
    fn add_fonts(&self, fonts: Vec<Cow<'static, [u8]>>) -> Result<()> {
        NoopTextSystem.add_fonts(fonts)
    }

    fn all_font_names(&self) -> Vec<String> {
        NoopTextSystem.all_font_names()
    }

    fn font_id(&self, descriptor: &Font) -> Result<FontId> {
        NoopTextSystem.font_id(descriptor)
    }

    fn font_metrics(&self, font_id: FontId) -> FontMetrics {
        NoopTextSystem.font_metrics(font_id)
    }

    fn typographic_bounds(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Bounds<f32>> {
        NoopTextSystem.typographic_bounds(font_id, glyph_id)
    }

    fn advance(&self, font_id: FontId, glyph_id: GlyphId) -> Result<Size<f32>> {
        NoopTextSystem.advance(font_id, glyph_id)
    }

    fn glyph_for_char(&self, font_id: FontId, ch: char) -> Option<GlyphId> {
        NoopTextSystem.glyph_for_char(font_id, ch)
    }

    fn glyph_raster_bounds(&self, _params: &RenderGlyphParams) -> Result<Bounds<DevicePixels>> {
        Ok(Bounds {
            origin: point(DevicePixels(0), DevicePixels(-8)),
            size: size(DevicePixels(6), DevicePixels(10)),
        })
    }

    fn rasterize_glyph(
        &self,
        params: &RenderGlyphParams,
        raster_bounds: Bounds<DevicePixels>,
    ) -> Result<(Size<DevicePixels>, Vec<u8>)> {
        self.rasterized.lock().push(params.clone());
        let area = (raster_bounds.size.width.0 * raster_bounds.size.height.0) as usize;
        Ok((raster_bounds.size, vec![u8::MAX; area]))
    }

    fn layout_line(&self, text: &str, font_size: Pixels, runs: &[FontRun]) -> LineLayout {
        NoopTextSystem.layout_line(text, font_size, runs)
    }

    fn recommended_rendering_mode(&self, font_id: FontId, font_size: Pixels) -> TextRenderingMode {
        NoopTextSystem.recommended_rendering_mode(font_id, font_size)
    }

    fn glyph_dilation_for_color(&self, _color: Hsla) -> u8 {
        let enabled = self
            .font_smoothing()
            .unwrap_or_else(|| self.platform_default.load(Ordering::Relaxed));
        if enabled {
            SMOOTHED_DILATION
        } else {
            UNSMOOTHED_DILATION
        }
    }

    fn set_font_smoothing(&self, enabled: Option<bool>) {
        let encoded = match enabled {
            None => UNSET,
            Some(false) => OFF,
            Some(true) => ON,
        };
        self.override_state.store(encoded, Ordering::Relaxed);
    }

    fn font_smoothing(&self) -> Option<bool> {
        match self.override_state.load(Ordering::Relaxed) {
            OFF => Some(false),
            ON => Some(true),
            _ => None,
        }
    }
}

struct TextView;

impl Render for TextView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().text_color(white()).child("A")
    }
}

#[test]
fn noop_text_system_font_smoothing_is_a_noop() {
    let text_system = TextSystem::new(Arc::new(NoopTextSystem));
    assert_eq!(text_system.font_smoothing(), None);
    text_system.set_font_smoothing(Some(false));
    assert_eq!(text_system.font_smoothing(), None);
    text_system.set_font_smoothing(Some(true));
    assert_eq!(text_system.font_smoothing(), None);
    assert_eq!(text_system.glyph_dilation_for_color(white()), 0);
}

#[test]
fn text_system_font_smoothing_override_and_reset() {
    let platform = Arc::new(RecordingTextSystem::new(true));
    let text_system = TextSystem::new(platform.clone());

    assert_eq!(text_system.font_smoothing(), None);
    assert_eq!(
        text_system.glyph_dilation_for_color(white()),
        SMOOTHED_DILATION
    );

    text_system.set_font_smoothing(Some(false));
    assert_eq!(text_system.font_smoothing(), Some(false));
    assert_eq!(
        text_system.glyph_dilation_for_color(white()),
        UNSMOOTHED_DILATION
    );

    platform.platform_default.store(false, Ordering::Relaxed);
    text_system.set_font_smoothing(Some(true));
    assert_eq!(text_system.font_smoothing(), Some(true));
    assert_eq!(
        text_system.glyph_dilation_for_color(white()),
        SMOOTHED_DILATION
    );

    text_system.set_font_smoothing(None);
    assert_eq!(text_system.font_smoothing(), None);
    assert_eq!(
        text_system.glyph_dilation_for_color(white()),
        UNSMOOTHED_DILATION
    );
}

#[test]
fn app_font_smoothing_toggle_refreshes_and_keys_atlas_by_dilation() {
    let platform = Arc::new(RecordingTextSystem::new(true));
    let mut cx = TestAppContext::with_text_system(platform.clone());
    let window = cx.add_window(|_, _| TextView);

    cx.read(|cx| assert_eq!(cx.font_smoothing(), None));
    cx.update_window(window.into(), |_, window, cx| {
        window.draw(cx).clear(cx);
    })
    .unwrap();

    let first_draw = platform.take_rasterized();
    assert!(!first_draw.is_empty());
    assert!(
        first_draw
            .iter()
            .all(|params| params.dilation == SMOOTHED_DILATION)
    );

    // Drawing again without changing font smoothing hits the sprite atlas.
    cx.update_window(window.into(), |_, window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    })
    .unwrap();
    assert!(platform.take_rasterized().is_empty());

    // Disabling canvas font smoothing schedules a window refresh and rasterizes
    // under the unsmoothed dilation key without clobbering the smoothed atlas entry.
    cx.update(|cx| {
        cx.set_font_smoothing(Some(false));
        assert_eq!(cx.font_smoothing(), Some(false));
    });
    cx.run_until_parked();

    let unsmoothed_draw = platform.take_rasterized();
    assert!(!unsmoothed_draw.is_empty());
    assert!(
        unsmoothed_draw
            .iter()
            .all(|params| params.dilation == UNSMOOTHED_DILATION)
    );

    // Forcing smoothing back on even with a false platform default reuses the
    // previously cached smoothed atlas tile without re-rasterizing.
    platform.platform_default.store(false, Ordering::Relaxed);
    cx.update(|cx| {
        cx.set_font_smoothing(Some(true));
        assert_eq!(cx.font_smoothing(), Some(true));
    });
    cx.run_until_parked();
    assert!(platform.take_rasterized().is_empty());

    // Resetting to None follows the false platform default and reuses the
    // cached unsmoothed atlas tile without re-rasterizing.
    cx.update(|cx| {
        cx.set_font_smoothing(None);
        assert_eq!(cx.font_smoothing(), None);
    });
    cx.run_until_parked();
    assert!(platform.take_rasterized().is_empty());
}
