//! `PlatformWindow` methods that gpui-fast adds, as one macro an upstream
//! `impl PlatformWindow for MacWindow` block invokes, so the block gains one
//! line instead of one body per method.

/// The four window composition methods (zed-industries/zed#62379), each
/// forwarding to [`crate::fast::composition`]. Expands inside the impl block.
macro_rules! composition_methods {
    () => {
        fn draw_composed(&self, scene: gpui::ComposedScene<'_>) {
            crate::fast::composition::draw_composed(&self.0, scene)
        }

        fn enable_window_composition(&self) -> anyhow::Result<()> {
            crate::fast::composition::enable_window_composition(&self.0)
        }

        fn create_native_surface(&self) -> anyhow::Result<Rc<dyn gpui::PlatformSurfaceAttachment>> {
            crate::fast::composition::create_native_surface(&self.0)
        }

        fn set_composition_order(
            &self,
            fast_surfaces: &[gpui::PlatformCompositionSurface],
        ) -> anyhow::Result<()> {
            crate::fast::composition::set_composition_order(&self.0, fast_surfaces)
        }
    };
}

pub(crate) use composition_methods;
