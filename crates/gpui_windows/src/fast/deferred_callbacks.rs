//! Delivers move, resize and hover notifications to GPUI after the window procedure returns.
//!
//! These callbacks run `Window::update`, which borrows the `App`. The window procedure can run
//! while the `App` is already borrowed by the caller: `WM_SIZE` arrives synchronously from
//! `SetWindowPos` when a `Window::resize` runs inside an update, and a mouse move or a
//! `TrackMouseEvent` notification can be delivered from inside one too. Borrowing again there
//! logs "RefCell already borrowed" and drops the notification.
//!
//! So the callbacks are registered wrapped: the window procedure still calls the stored callback
//! where upstream does, and the wrapper hands the call to the foreground executor, which runs it
//! once the procedure has returned and keeps arrival order. Anything the frame that follows the
//! message needs, such as the renderer's size, is updated synchronously by the window procedure.

use std::{cell::RefCell, rc::Rc};

use gpui::{Pixels, Size};

use crate::WindowsWindow;

/// Forwarded to by `WindowsWindow::on_resize`.
pub(crate) fn on_resize(window: &WindowsWindow, callback: Box<dyn FnMut(Size<Pixels>, f32)>) {
    let callback = Rc::new(RefCell::new(callback));
    let executor = window.executor.clone();
    window
        .state
        .callbacks
        .resize
        .set(Some(Box::new(move |size, scale_factor| {
            let callback = callback.clone();
            executor
                .spawn(async move { (callback.borrow_mut())(size, scale_factor) })
                .detach();
        })));
}

/// Forwarded to by `WindowsWindow::on_moved`.
pub(crate) fn on_moved(window: &WindowsWindow, callback: Box<dyn FnMut()>) {
    let callback = Rc::new(RefCell::new(callback));
    let executor = window.executor.clone();
    window.state.callbacks.moved.set(Some(Box::new(move || {
        let callback = callback.clone();
        executor
            .spawn(async move { (callback.borrow_mut())() })
            .detach();
    })));
}

/// Forwarded to by `WindowsWindow::on_hover_status_change`.
pub(crate) fn on_hovered_status_change(window: &WindowsWindow, callback: Box<dyn FnMut(bool)>) {
    let callback = Rc::new(RefCell::new(callback));
    let executor = window.executor.clone();
    window
        .state
        .callbacks
        .hovered_status_change
        .set(Some(Box::new(move |hovered| {
            let callback = callback.clone();
            executor
                .spawn(async move { (callback.borrow_mut())(hovered) })
                .detach();
        })));
}
