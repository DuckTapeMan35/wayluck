use crate::{Wayluck, entities::XMenuId};
use smithay::{
    desktop::{Window, WindowSurfaceType},
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point},
    xwayland::X11Surface,
};

impl Wayluck {
    pub fn x_menus_shown(&self) -> impl DoubleEndedIterator<Item = &Window> {
        let shown = self.x_has_keyboard();
        self.x_placed.menus().filter(move |_| shown)
    }

    pub fn x_menu_under(
        &self,
        at: Point<f64, Logical>,
    ) -> Option<(WlSurface, Point<f64, Logical>)> {
        self.x_menus_shown().rev().find_map(|menu| {
            let x11 = menu.x11_surface()?;
            let origin = x11.last_configure().loc;
            let (surface, loc) = x11.surface_under(at, origin, WindowSurfaceType::ALL)?;
            Some((surface, loc.to_f64()))
        })
    }
}

pub(super) fn mapped(state: &mut Wayluck, window: X11Surface) {
    if super::windows::covered_monitor(state, &window).is_some() {
        return;
    }
    tracing::debug!(
        "X: menu {} at {:?}",
        window.window_id(),
        window.last_configure()
    );
    if state.x_placed.menu_of(&window).is_none() {
        XMenuId::spawn(state, window);
    }
}

pub(super) fn moved(state: &mut Wayluck, window: &X11Surface) {
    if state.x_placed.menu_of(window).is_some() {
        state.queue_redraw();
    }
}

pub(super) fn gone(state: &mut Wayluck, window: &X11Surface) {
    if let Some(id) = state.x_placed.menu_of(window) {
        id.despawn(state);
    }
}
