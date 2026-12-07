//! Canvas-only font smoothing override on [`crate::TextSystem`] and [`crate::App`].
//!
//! On platforms that support glyph coverage smoothing (macOS), callers can
//! disable or force canvas smoothing per application without modifying
//! process-wide OS preferences such as `AppleFontSmoothing`.

/// Default no-op setter for [`crate::PlatformTextSystem::set_font_smoothing`].
pub(crate) fn default_set(_enabled: Option<bool>) {}

/// Default getter for [`crate::PlatformTextSystem::font_smoothing`].
pub(crate) fn default_get() -> Option<bool> {
    None
}

impl crate::TextSystem {
    /// Overrides canvas font smoothing when supported by the platform
    /// (`None` follows the platform default).
    pub fn set_font_smoothing(&self, enabled: Option<bool>) {
        self.platform_text_system.set_font_smoothing(enabled);
    }

    /// Returns the current canvas font smoothing override
    /// (`None` follows the platform default).
    pub fn font_smoothing(&self) -> Option<bool> {
        self.platform_text_system.font_smoothing()
    }
}

impl crate::App {
    /// Overrides canvas font smoothing for the application when supported by
    /// the platform (`None` follows the platform default), refreshing open
    /// windows when the setting changes.
    ///
    /// On macOS, passing `Some(false)` renders GPUI canvas glyphs without the
    /// luminance-dependent coverage boost while leaving native AppKit menus and
    /// `AppleFontSmoothing` untouched. On platforms without a font smoothing
    /// override, this is a no-op.
    pub fn set_font_smoothing(&mut self, enabled: Option<bool>) {
        if self.text_system.font_smoothing() != enabled {
            self.text_system.set_font_smoothing(enabled);
            self.refresh_windows();
        }
    }

    /// Returns the current canvas font smoothing override for the application
    /// (`None` follows the platform default).
    pub fn font_smoothing(&self) -> Option<bool> {
        self.text_system.font_smoothing()
    }
}
