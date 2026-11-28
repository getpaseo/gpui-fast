//! A window that asks not to be shown stays unmapped.

use crate::PlatformWindow;

/// Maps a new window unless it asked not to be shown: mapping it would flash it
/// before anything can hide it. `activate` maps it on demand.
pub(crate) fn map_if_shown(platform_window: &mut dyn PlatformWindow, show: bool) {
    if show {
        platform_window.map_window().unwrap();
    }
}
