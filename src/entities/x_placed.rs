use crate::{
    Wayluck,
    entities::{XDockId, XMenuId},
};
use smithay::{desktop::Window, xwayland::X11Surface};

#[derive(Default)]
pub struct XPlaced {
    menus: Vec<(XMenuId, Window)>,
    docks: Vec<(XDockId, Window)>,
}

impl XPlaced {
    pub fn menus(&self) -> impl DoubleEndedIterator<Item = &Window> {
        self.menus.iter().map(|(_, w)| w)
    }

    pub fn docks(&self) -> impl DoubleEndedIterator<Item = &Window> {
        self.docks.iter().map(|(_, w)| w)
    }

    pub fn menu_of(&self, x11: &X11Surface) -> Option<XMenuId> {
        let found = self
            .menus
            .iter()
            .find(|(_, w)| w.x11_surface() == Some(x11));
        found.map(|(id, _)| *id)
    }

    pub fn dock_of(&self, x11: &X11Surface) -> Option<XDockId> {
        let found = self
            .docks
            .iter()
            .find(|(_, w)| w.x11_surface() == Some(x11));
        found.map(|(id, _)| *id)
    }
}

impl XMenuId {
    pub fn spawn(state: &mut Wayluck, x11: X11Surface) -> XMenuId {
        let id = XMenuId::new(&mut state.entities);
        state.x_placed.menus.push((id, Window::new_x11_window(x11)));
        state.queue_redraw();
        id
    }

    pub fn deinit(self, state: &mut Wayluck) {
        state.x_placed.menus.retain(|(id, _)| *id != self);
        state.queue_redraw();
    }
}

impl XDockId {
    pub fn spawn(state: &mut Wayluck, x11: X11Surface) -> XDockId {
        let id = XDockId::new(&mut state.entities);
        state.x_placed.docks.push((id, Window::new_x11_window(x11)));
        state.queue_redraw();
        state.reserved_changed();
        id
    }

    pub fn deinit(self, state: &mut Wayluck) {
        state.x_placed.docks.retain(|(id, _)| *id != self);
        state.queue_redraw();
        state.reserved_changed();
    }
}
