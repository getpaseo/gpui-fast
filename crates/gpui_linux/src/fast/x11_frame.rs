//! Demand-driven X11 frames.
//!
//! A window's refresh timer parks when a tick leaves no frame requested and is
//! started again by the next request, so a static window costs no wakeups.

//!
//! The same per-window state also holds whether this window asked X to map it,
//! which lets `activate` map a window that was created hidden without a client
//! round trip, and `resize` know whether a `ConfigureNotify` will arrive. The
//! `MapNotify` and `UnmapNotify` arms keep it in sync, which covers maps and
//! unmaps made on another X connection (the desktop shell shows and hides
//! windows that way).

use crate::linux::{RefreshState, X11Client, X11ClientState, X11WindowStatePtr};
use calloop::{
    LoopHandle,
    ping::{Ping, PingSource},
};
use gpui::{Pixels, Size, px};
use gpui_util::ResultExt as _;
use std::{cell::Cell, rc::Rc};
use x11rb::protocol::xproto::{self, ConnectionExt as _};

pub(crate) struct FrameDemand {
    requested: Cell<bool>,
    parked: Cell<bool>,
    mapped: Cell<bool>,
    ping: Ping,
}

impl FrameDemand {
    pub(crate) fn new(ping: &Ping) -> Rc<Self> {
        Rc::new(Self {
            requested: Cell::new(true),
            parked: Cell::new(false),
            mapped: Cell::new(false),
            ping: ping.clone(),
        })
    }

    pub(crate) fn is_mapped(&self) -> bool {
        self.mapped.get()
    }

    pub(crate) fn set_mapped(&self, mapped: bool) {
        self.mapped.set(mapped);
    }

    pub(crate) fn request(&self) {
        self.requested.set(true);
        if self.parked.get() {
            self.ping.ping();
        }
    }

    pub(crate) fn begin_tick(&self) {
        self.requested.set(false);
    }

    /// Parks the window unless the tick left a frame requested.
    pub(crate) fn park_if_idle(&self) -> bool {
        let idle = !self.requested.get();
        self.parked.set(idle);
        idle
    }

    pub(crate) fn needs_restart(&self) -> bool {
        self.parked.get() && self.requested.get()
    }

    pub(crate) fn resumed(&self) {
        self.parked.set(false);
    }

    pub(crate) fn hidden(&self) {
        self.parked.set(false);
        self.requested.set(true);
    }
}

pub(crate) fn waker(demand: &Rc<FrameDemand>) -> Rc<dyn Fn()> {
    let demand = demand.clone();
    Rc::new(move || demand.request())
}

/// Registers the source that restarts parked refresh loops when a frame is
/// requested, and keeps it with the client's other registrations.
pub(crate) fn register_frame_source(
    handle: &LoopHandle<'static, ()>,
    source: PingSource,
    client: &X11Client,
) -> anyhow::Result<()> {
    let token = handle
        .insert_source(source, {
            let client = client.clone();
            move |_, _, _| restart_parked_refresh_loops(&mut client.0.borrow_mut())
        })
        .map_err(|err| anyhow::anyhow!("Failed to initialize X11 frame source: {err:?}"))?;
    client.0.borrow_mut().registrations.push(token);
    Ok(())
}

/// Called at the end of a refresh tick. A parked window's timer is dropped by
/// the caller; its `refresh_state` keeps the stale token until the window is
/// restarted or hidden, which removing a dropped source tolerates.
pub(crate) fn park_refresh_loop(client: &X11Client, x_window: xproto::Window) -> bool {
    client
        .0
        .borrow()
        .windows
        .get(&x_window)
        .is_some_and(|window| window.fast_frame.park_if_idle())
}

pub(crate) fn restart_parked_refresh_loops(client: &mut X11ClientState) {
    let restart = client
        .windows
        .iter()
        .filter(|(_, window)| window.fast_frame.needs_restart())
        .filter_map(|(x_window, window)| match window.refresh_state {
            Some(RefreshState::PeriodicRefresh { refresh_rate, .. }) => {
                Some((*x_window, refresh_rate))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    for (x_window, refresh_rate) in restart {
        let event_loop_token = client.start_refresh_loop(x_window, refresh_rate);
        if let Some(window) = client.windows.get_mut(&x_window) {
            window.fast_frame.resumed();
            window.refresh_state = Some(RefreshState::PeriodicRefresh {
                refresh_rate,
                event_loop_token,
            });
        }
    }
}

/// Records the size of a window that was never mapped. X never sends
/// `ConfigureNotify` for it. The resize callback does not run: it re-enters
/// the App, which is already borrowed while a caller drives the resize (test
/// infrastructure syncs the window with `bounds_changed` afterwards).
pub(crate) fn record_unmapped_resize(
    window: &X11WindowStatePtr,
    mapped: bool,
    width: u32,
    height: u32,
) {
    if mapped {
        return;
    }
    let mut state = window.state.borrow_mut();
    state.bounds.size = Size::<Pixels> {
        width: px(width as f32 / state.scale_factor),
        height: px(height as f32 / state.scale_factor),
    };
    match crate::linux::query_render_extent(&window.xcb, window.x_window) {
        Ok(gpu_size) => {
            if let Some(renderer) = &mut state.renderer {
                renderer.update_drawable_size(gpu_size);
            }
        }
        Err(error) => log::error!("X11 QueryRenderExtent failed: {error}"),
    }
}

/// Maps a window that was created hidden.
pub(crate) fn map_if_hidden(window: &X11WindowStatePtr) {
    if window.fast_frame.is_mapped() {
        return;
    }
    crate::linux::check_reply(
        || "X11 MapWindow failed.",
        window.xcb.map_window(window.x_window),
    )
    .log_err();
    window.fast_frame.set_mapped(true);
}
