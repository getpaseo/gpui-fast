//! The error for an update of a window that was removed, and the callbacks
//! that stay quiet about it.
//!
//! A platform can deliver a callback after the message that removed the window
//! — a dismissed menu popup, a closed child window — and the window update
//! then fails. That is an expected outcome, not an error, and is the *only*
//! failure the platform callbacks ignore. Every other failure, in particular a
//! re-entrant borrow of the `App`, is still logged: it is the signal that a
//! callback fired while the `App` was already borrowed, which is a real bug in
//! the platform's delivery timing.

use crate::{AnyWindowHandle, App, Window};
use anyhow::Result;

/// The window a platform callback was addressed to no longer exists.
#[derive(Debug)]
pub(crate) struct WindowRemoved;

impl std::fmt::Display for WindowRemoved {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("window not found")
    }
}

impl std::error::Error for WindowRemoved {}

/// The error `App::update_window_id` returns for a window that is gone.
/// Upstream's is a plain "window not found" context; this one can be told
/// apart from a real failure by [`WindowResultExt::log_err`], which stays
/// quiet for it.
pub(crate) fn error() -> anyhow::Error {
    WindowRemoved.into()
}

/// Upstream's `log_err`, except that it does not log the failure that means a
/// window was removed before a platform callback for it was delivered:
/// anything else is logged at ERROR level as it always was.
pub(crate) trait WindowResultExt {
    type Ok;

    fn log_err(self) -> Option<Self::Ok>;
}

impl<T, E> WindowResultExt for std::result::Result<T, E>
where
    E: std::fmt::Display + 'static,
{
    type Ok = T;

    #[track_caller]
    fn log_err(self) -> Option<T> {
        match self {
            Ok(value) => Some(value),
            Err(error) => {
                let removed = (&error as &dyn std::any::Any)
                    .downcast_ref::<anyhow::Error>()
                    .is_some_and(|error| error.downcast_ref::<WindowRemoved>().is_some());
                if removed {
                    None
                } else {
                    gpui_util::ResultExt::log_err(Err::<T, E>(error))
                }
            }
        }
    }
}

/// Runs `result` through [`WindowResultExt::log_err`].
fn ignore_if_window_removed<T>(result: Result<T>) -> Option<T> {
    WindowResultExt::log_err(result)
}

/// Runs `update` on a window one foreground tick later, ignoring a window that
/// is gone by then: a move the platform performs synchronously, a
/// `setFrameTopLeftPoint:` from `Window::set_position` say, notifies the move
/// before that call returns, so the callback runs while the caller is still
/// inside an `App` update and `handle.update` could not borrow it. The bounds
/// still land one tick later, so a caller that reads them after the move sees
/// the new value.
pub(crate) fn update_later(
    handle: AnyWindowHandle,
    cx: &mut crate::AsyncApp,
    update: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let mut cx = cx.clone();
    cx.foreground_executor()
        .clone()
        .spawn(async move {
            ignore_if_window_removed(handle.update(&mut cx, |_, window, app| update(window, app)));
        })
        .detach();
}

/// Runs `update` on a window now, or one foreground tick later when the
/// platform delivered the callback while the `App` was already borrowed: a
/// platform that notifies a change synchronously, from inside the call that
/// made it, would otherwise fail `handle.update` with a re-entrant borrow.
pub(crate) fn update_or_defer(
    handle: AnyWindowHandle,
    cx: &mut crate::AsyncApp,
    update: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    let mut cx = cx.clone();
    if cx.fast_is_borrowed() {
        let executor = cx.foreground_executor().clone();
        executor
            .spawn(async move {
                ignore_if_window_removed(
                    handle.update(&mut cx, |_, window, app| update(window, app)),
                );
            })
            .detach();
    } else {
        ignore_if_window_removed(handle.update(&mut cx, |_, window, app| update(window, app)));
    }
}
