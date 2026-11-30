mod activation;
pub mod animation;
mod apply;
mod atomic;
mod decoration;
mod list;
mod popups;
mod taskbars;
mod xdg_shell;

use crate::Wayluck;
pub use animation::{Curve, Setting, Spring};
pub use apply::Change;
pub use atomic::Pending;
pub use list::ToplevelList;
use smithay::{
    desktop::Window,
    wayland::{
        compositor::with_states,
        shell::xdg::{ToplevelSurface, XdgToplevelSurfaceData},
    },
};
pub use taskbars::Taskbars;
pub use xdg_shell::handle_commit;

/// What kind of window one is, whoever its client is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Normal,
    Dialog,
    Utility,
    Splash,
    Notification,
    Menu,
    Toolbar,
}

/// A window's title and app id, as far as its client has said.
pub type Names = (Option<String>, Option<String>);

/// What a client called its window: an X window's title, and its class
/// (WM_CLASS's second half) as its app id.
pub fn names(window: &Window) -> Names {
    if let Some(x11) = window.x11_surface() {
        let some = |s: String| Some(s).filter(|s| !s.is_empty());
        return (some(x11.title()), some(x11.class()));
    }
    match window.toplevel() {
        Some(toplevel) => toplevel_names(toplevel),
        None => (None, None),
    }
}

/// What a Wayland client called its window.
pub fn toplevel_names(toplevel: &ToplevelSurface) -> Names {
    with_states(toplevel.wl_surface(), |states| {
        let data = states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .unwrap()
            .lock()
            .unwrap();
        (data.title.clone(), data.app_id.clone())
    })
}

impl Wayluck {
    /// No window manager to wait for any more: windows still waiting for
    /// their first configure get it, empty (the client picks its size).
    pub fn configure_waiting(&mut self) {
        for id in std::mem::take(&mut self.windows.waiting) {
            if let Some(toplevel) = self.windows.get(id).and_then(|w| w.toplevel()) {
                toplevel.send_configure();
            }
        }
    }
}
