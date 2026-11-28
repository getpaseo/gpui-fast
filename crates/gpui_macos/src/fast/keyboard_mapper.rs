//! The keyboard mapper, created on first use.
//!
//! `MacKeyboardLayout::new` queries the input source, which is only needed
//! once a key is pressed or a key equivalent is asked for — never for the
//! first frame.

use std::rc::Rc;

use crate::keyboard::{MacKeyboardLayout, MacKeyboardMapper};
use gpui::PlatformKeyboardLayout as _;

#[derive(Default)]
pub(crate) struct LazyKeyboardMapper(Option<Rc<MacKeyboardMapper>>);

impl LazyKeyboardMapper {
    /// Nothing is created until the first [`Self::get`].
    pub(crate) fn new() -> Self {
        Self(None)
    }

    /// The mapper for the current keyboard layout, created on first use.
    pub(crate) fn get(&mut self) -> Rc<MacKeyboardMapper> {
        self.0
            .get_or_insert_with(|| {
                let layout = MacKeyboardLayout::new();
                Rc::new(MacKeyboardMapper::new(layout.id()))
            })
            .clone()
    }

    /// Replaces the mapper after the keyboard layout changed.
    pub(crate) fn reset(&mut self, layout: &MacKeyboardLayout) {
        self.0 = Some(Rc::new(MacKeyboardMapper::new(layout.id())));
    }
}
