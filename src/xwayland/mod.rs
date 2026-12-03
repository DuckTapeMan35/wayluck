//! X clients: Xwayland, and wayluck as its X window manager (smithay's
//! X11Wm). What X asks of its window manager comes here first, and each
//! kind of request goes to the module that handles it: X windows (shown,
//! placed, closed like any other window), X's menus and tooltips, and the
//! clipboard between X and Wayland.

mod docks;
mod door;
mod hints;
mod menus;
mod portal;
mod requests;
mod screencast;
mod selection;
mod stand_in;
mod struts;
mod windows;

use crate::{Wayluck, input::KeyboardFocus};
pub use door::Door;
pub use hints::Hints;
use rustix::io::FdFlags;
pub use selection::WaylandSelections;
use smithay::{
    reexports::{
        calloop::LoopHandle,
        wayland_server::{Client, protocol::wl_surface::WlSurface},
    },
    utils::{Logical, Rectangle},
    wayland::{
        selection::SelectionTarget,
        xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    },
    xwayland::{
        X11Surface, X11Wm, XWayland, XWaylandEvent, XwmHandler,
        xwm::{Reorder, ResizeEdge, WmWindowProperty, X11Window, XwmId},
    },
};
use std::{
    os::{
        fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd},
        unix::net::{UnixListener, UnixStream},
    },
    process::Stdio,
};
pub use struts::Strut;

impl Wayluck {
    fn start_xwayland(&mut self, handle: &LoopHandle<'static, Wayluck>) {
        // Its display is claimed as the door's is, so no other wayluck takes
        // it: Xwayland listens where it's claimed (where wayluck reaches
        // it), and smithay makes its socket file and lock file.
        let claimed = (0..door::DISPLAYS).find_map(|n| Some((n, door::claim(n)?)));
        let Some((number, claimed)) = claimed else {
            tracing::warn!("no X clients: every X display is taken");
            return self.x_door_turn_away();
        };
        let (xwayland, client) = match self.spawn_xwayland(number, &claimed) {
            Ok(spawned) => spawned,
            Err(e) => {
                tracing::warn!("no X clients: can't start Xwayland: {e}");
                return self.x_door_turn_away();
            }
        };
        let number = xwayland.display_number();
        let wm_handle = handle.clone();
        let source = handle.insert_source(xwayland, move |event, _, state| match event {
            XWaylandEvent::Ready { x11_socket, .. } => {
                state.xwayland_ready(&wm_handle, x11_socket, client.clone(), number);
            }
            XWaylandEvent::Error => {
                tracing::warn!("Xwayland exited while starting");
                state.x_door_turn_away();
            }
        });
        match source {
            Ok(token) => self.xwayland = Some(token),
            Err(e) => {
                tracing::warn!("no X clients: {e}");
                self.x_door_turn_away();
            }
        }
    }

    fn spawn_xwayland(
        &self,
        number: u32,
        claimed: &UnixListener,
    ) -> std::io::Result<(XWayland, Client)> {
        // Only the door may connect: by the cookie in the file in memory
        // Xwayland's given (as its own descriptor, from its own /proc/self; kept
        // from the programs wayluck starts, but for this one).
        let authority = self.x_authority().map(|fd| fd.try_clone_to_owned());
        let authority = authority.and_then(|fd| fd.ok());
        let given: Vec<BorrowedFd> = (authority.iter().map(|fd| fd.as_fd()))
            .chain([claimed.as_fd()])
            .collect();
        let kept_on_exec = |kept: bool| {
            let flags = if kept {
                FdFlags::empty()
            } else {
                FdFlags::CLOEXEC
            };
            for fd in &given {
                let _ = rustix::io::fcntl_setfd(fd, flags);
            }
        };
        let file = (authority.as_ref()).map(|fd| format!("/proc/self/fd/{}", fd.as_raw_fd()));
        let args = (file.into_iter())
            .flat_map(|file| ["-auth".to_string(), file])
            .chain(["-listenfd".to_string(), claimed.as_raw_fd().to_string()]);
        kept_on_exec(true);
        let spawned = XWayland::spawn(
            &self.display_handle,
            number,
            std::iter::empty::<(String, String)>(),
            args,
            false,
            Stdio::null(),
            Stdio::inherit(),
            |_| (),
        );
        kept_on_exec(false);
        spawned
    }

    fn xwayland_ready(
        &mut self,
        handle: &LoopHandle<'static, Wayluck>,
        x11_socket: UnixStream,
        client: Client,
        number: u32,
    ) {
        let dh = self.display_handle.clone();
        match X11Wm::start_wm(handle.clone(), &dh, x11_socket, client) {
            Ok(wm) => {
                tracing::info!("Xwayland ready on :{number}");
                self.xwm = Some(wm);
                selection::ready(self);
                self.x_door_open(number);
                self.x_hints_start();
            }
            Err(e) => {
                tracing::warn!("can't be Xwayland's window manager: {e}");
                self.x_door_turn_away();
            }
        }
    }

    pub fn x_has_keyboard(&self) -> bool {
        let focus = self.seat.get_keyboard().and_then(|k| k.current_focus());
        matches!(focus, Some(KeyboardFocus::X11(..)))
    }
}

impl XWaylandShellHandler for Wayluck {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    fn surface_associated(&mut self, _xwm: XwmId, _surface: WlSurface, window: X11Surface) {
        windows::associated(self, &window);
    }
}

impl XwmHandler for Wayluck {
    /// Its client has drawn at the size it was told.
    fn sync_request_acked(&mut self, _xwm: XwmId, window: X11Surface) {
        self.x_synced(&window);
    }

    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        // Its events come only once it's started.
        self.xwm
            .as_mut()
            .expect("X window manager events before it started")
    }

    fn disconnected(&mut self, xwm: XwmId) {
        if self.xwm.as_ref().is_some_and(|wm| wm.id() == xwm) {
            self.xwm = None;
        }
    }

    fn new_window(&mut self, _xwm: XwmId, window: X11Surface) {
        tracing::debug!("X: new window {}", window.window_id());
    }

    fn new_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        tracing::debug!("X: new override-redirect window {}", window.window_id());
    }

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        windows::map_request(&window);
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        menus::mapped(self, window);
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        menus::gone(self, &window);
        docks::gone(self, &window);
        windows::unmapped(self, &window);
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        menus::gone(self, &window);
        docks::gone(self, &window);
        windows::destroyed(self, &window);
    }

    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        windows::configure_request(self, &window, (x, y), (w, h));
    }

    fn property_notify(&mut self, _xwm: XwmId, window: X11Surface, property: WmWindowProperty) {
        windows::property_changed(self, &window, property);
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        windows::fullscreen_request(self, &window, true);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        windows::fullscreen_request(self, &window, false);
    }

    fn demands_attention_request(&mut self, _xwm: XwmId, window: X11Surface) {
        windows::demands_attention(self, &window, true);
    }

    fn undemands_attention_request(&mut self, _xwm: XwmId, window: X11Surface) {
        windows::demands_attention(self, &window, false);
    }

    fn active_window_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _timestamp: u32,
        _currently_active: Option<X11Surface>,
    ) {
        windows::activate_request(self, &window);
    }

    fn configure_notify(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        _geometry: Rectangle<i32, Logical>,
        _above: Option<X11Window>,
    ) {
        menus::moved(self, &window);
        docks::moved(self, &window);
    }

    fn resize_request(
        &mut self,
        _xwm: XwmId,
        _window: X11Surface,
        _button: u32,
        _edge: ResizeEdge,
    ) {
    }

    fn move_request(&mut self, _xwm: XwmId, _window: X11Surface, _button: u32) {}

    fn allow_selection_access(&mut self, _xwm: XwmId, selection: SelectionTarget) -> bool {
        selection::may_paste(self, selection)
    }

    fn send_selection(
        &mut self,
        _xwm: XwmId,
        selection: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
    ) {
        selection::paste(self, selection, mime_type, fd);
    }

    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        selection::copied(self, selection, mime_types);
    }

    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        selection::cleared(self, selection);
    }
}
