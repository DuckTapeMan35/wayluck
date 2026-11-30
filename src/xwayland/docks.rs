use crate::{Wayluck, entities::XDockId};
use smithay::{
    desktop::WindowSurfaceType,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
    xwayland::{X11Surface, xwm::WmWindowType},
};

impl Wayluck {
    pub fn x_dock_under(
        &self,
        at: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.x_placed.docks().rev().find_map(|dock| {
            let x11 = dock.x11_surface()?;
            let origin = x11.last_configure().loc;
            let (surface, loc) = x11.surface_under(at, origin, WindowSurfaceType::ALL)?;
            Some((surface, loc.to_f64()))
        })
    }
}

pub(super) fn is_dock(window: &X11Surface) -> bool {
    window.window_type() == Some(WmWindowType::Dock)
}

pub(super) fn mapped(state: &mut Wayluck, window: X11Surface) {
    tracing::info!(
        "X: dock {} at {:?}",
        window.window_id(),
        window.last_configure()
    );
    if state.x_placed.dock_of(&window).is_none() {
        XDockId::spawn(state, window);
    }
}

pub(super) fn moved(state: &mut Wayluck, window: &X11Surface) {
    if state.x_placed.dock_of(window).is_some() {
        state.queue_redraw();
    }
}

pub(super) fn gone(state: &mut Wayluck, window: &X11Surface) {
    if let Some(id) = state.x_placed.dock_of(window) {
        id.despawn(state);
    }
}
