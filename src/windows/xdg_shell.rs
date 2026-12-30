//! xdg-shell: clients' windows (toplevels), their popups. wayluck keeps them;
//! it doesn't show them anywhere until something places them.

use crate::{
    Wayluck,
    entities::{WindowId, windows::Windows},
    layers, windows,
    wm::FullscreenRequest,
};
use smithay::{
    desktop::Window,
    output::Output,
    reexports::wayland_server::protocol::{wl_output, wl_seat, wl_surface::WlSurface},
    utils::Serial,
    wayland::shell::xdg::{
        PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState,
    },
};

impl XdgShellHandler for Wayluck {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_shell_state
    }

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let id = WindowId::spawn(self, Window::new_wayland_window(surface));
        tracing::info!("new window {id}");
    }

    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = Windows::id_of(surface.wl_surface()) {
            tracing::info!("window {id} closed: {}", title_of(&surface));
            id.despawn(self);
        }
    }

    // The window manager hears what a window is called, as it changes.
    fn title_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = Windows::id_of(surface.wl_surface()) {
            self.wm_window_title(id);
            self.list_names_changed(id);
        }
    }

    fn app_id_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = Windows::id_of(surface.wl_surface()) {
            self.wm_window_app_id(id);
            self.list_names_changed(id);
        }
    }

    fn parent_changed(&mut self, surface: ToplevelSurface) {
        if let Some(id) = Windows::id_of(surface.wl_surface()) {
            self.wm_window_parent(id);
        }
    }

    // Fullscreen is the window manager's to give: a client's asking goes
    // to it, and its answer comes in a transaction.
    fn fullscreen_request(
        &mut self,
        surface: ToplevelSurface,
        output: Option<wl_output::WlOutput>,
    ) {
        let output = output.as_ref().and_then(Output::from_resource);
        fullscreen_request(self, &surface, FullscreenRequest::On(output));
    }

    fn unfullscreen_request(&mut self, surface: ToplevelSurface) {
        fullscreen_request(self, &surface, FullscreenRequest::Off);
    }

    // Popups (menus, tooltips).
    fn new_popup(&mut self, surface: PopupSurface, positioner: PositionerState) {
        Wayluck::new_popup(self, surface, positioner);
    }

    // A dismissed menu goes without a last commit: the frame without it.
    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.queue_redraw();
    }

    fn grab(&mut self, surface: PopupSurface, seat: wl_seat::WlSeat, serial: Serial) {
        self.grab_popup(surface, seat, serial);
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        self.reposition_popup(surface, positioner, token);
    }
}

/// After a commit: a toplevel's first commit is answered with its first
/// configure (it can't draw anything before that), once the window manager,
/// if there is one, has placed it.
pub fn handle_commit(state: &mut Wayluck, surface: &WlSurface) {
    if state.popup_committed(surface) || layers::shell::layer_committed(state, surface) {
        return;
    }
    let Some(id) = Windows::id_of(surface) else {
        return;
    };
    let Some(window) = state.windows.get(id) else {
        return;
    };
    window.on_commit();
    // Size limits are set with a commit: the window manager hears changes.
    state.wm_size_hints(id);
    // An X window's surface: Xwayland draws it when it likes.
    let Some(toplevel) = window.toplevel().cloned() else {
        return;
    };
    if toplevel.is_initial_configure_sent() {
        return;
    }
    // Its first commit: clients listing windows hear of it.
    state.list_window(id);
    // A window manager decides where it goes first, so the first configure
    // has its size (Wayluck::apply sends it then).
    if state.wm.manager.is_some() && !state.windows.decided(id) {
        state.windows.wait(id);
        // The window manager hears of it now, with everything its client
        // set up first (names, parent, size limits).
        state.wm_window_added(id);
        return;
    }
    tracing::info!("configuring {}", title_of(&toplevel));
    toplevel.send_configure();
}

/// A client asked to be fullscreen (on), or to stop. With no window manager
/// to ask, the answer is no: a configure with its state as it was. (Not
/// before its first configure, which waits for the window manager.)
fn fullscreen_request(state: &mut Wayluck, surface: &ToplevelSurface, request: FullscreenRequest) {
    let asked = Windows::id_of(surface.wl_surface())
        .is_some_and(|id| state.wm_fullscreen_request(id, request));
    if !asked && surface.is_initial_configure_sent() {
        surface.send_configure();
    }
}

/// A toplevel's title, or "(untitled)", for the log.
fn title_of(surface: &ToplevelSurface) -> String {
    windows::toplevel_names(surface)
        .0
        .unwrap_or_else(|| "(untitled)".into())
}
