//! What a window does when the platform reports it became active or inactive.

use crate::{App, SystemWindowTabController, Window};

/// Records the window's new active state and tells its observers.
pub(crate) fn changed(window: &mut Window, active: bool, cx: &mut App) {
    window.active.set(active);
    window.modifiers = window.platform_window.modifiers();
    window.capslock = window.platform_window.capslock();
    window
        .activation_observers
        .clone()
        .retain(|callback| callback(window, cx));

    window.bounds_changed(cx);
    window.refresh();

    SystemWindowTabController::update_last_active(cx, window.handle.id);
}
