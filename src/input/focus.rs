use crate::{Wayluck, entities::WindowId, layers};
use smithay::{
    backend::input::{InputTime, KeyState},
    desktop::PopupKind,
    input::{
        Seat,
        keyboard::{KeyboardTarget, KeysymHandle, ModifiersState},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{IsAlive, SERIAL_COUNTER, Serial},
    wayland::seat::WaylandFocus,
    xwayland::X11Surface,
};
use std::borrow::Cow;

#[derive(Clone, Debug, PartialEq)]
pub enum KeyboardFocus {
    /// A window's, a bar's, a popup's surface.
    Surface(WlSurface),
    /// An X window, and the surface Xwayland draws it on (KeyboardFocus::x11).
    /// Boxed: an X11Surface is big, and most focus is a surface's.
    X11(Box<X11Surface>, WlSurface),
}

impl KeyboardFocus {
    pub fn x11(window: &X11Surface) -> Option<Self> {
        Some(KeyboardFocus::X11(
            Box::new(window.clone()),
            window.wl_surface()?,
        ))
    }

    pub fn surface(&self) -> &WlSurface {
        match self {
            KeyboardFocus::Surface(surface) | KeyboardFocus::X11(_, surface) => surface,
        }
    }
}

impl From<WlSurface> for KeyboardFocus {
    fn from(surface: WlSurface) -> Self {
        KeyboardFocus::Surface(surface)
    }
}

impl From<PopupKind> for KeyboardFocus {
    fn from(popup: PopupKind) -> Self {
        KeyboardFocus::Surface(popup.wl_surface().clone())
    }
}

impl From<KeyboardFocus> for WlSurface {
    fn from(focus: KeyboardFocus) -> Self {
        focus.surface().clone()
    }
}

impl IsAlive for KeyboardFocus {
    fn alive(&self) -> bool {
        match self {
            KeyboardFocus::Surface(surface) => surface.alive(),
            KeyboardFocus::X11(x11, surface) => x11.alive() && surface.alive(),
        }
    }
}

impl WaylandFocus for KeyboardFocus {
    fn wl_surface(&self) -> Option<Cow<'_, WlSurface>> {
        Some(Cow::Borrowed(self.surface()))
    }
}

impl KeyboardTarget<Wayluck> for KeyboardFocus {
    fn enter(
        &self,
        seat: &Seat<Wayluck>,
        data: &mut Wayluck,
        keys: Vec<KeysymHandle<'_>>,
        serial: Serial,
    ) {
        match self {
            KeyboardFocus::Surface(s) => KeyboardTarget::enter(s, seat, data, keys, serial),
            KeyboardFocus::X11(x, _) => KeyboardTarget::enter(&**x, seat, data, keys, serial),
        }
    }

    fn leave(&self, seat: &Seat<Wayluck>, data: &mut Wayluck, serial: Serial) {
        match self {
            KeyboardFocus::Surface(s) => KeyboardTarget::leave(s, seat, data, serial),
            KeyboardFocus::X11(x, _) => KeyboardTarget::leave(&**x, seat, data, serial),
        }
    }

    fn key(
        &self,
        seat: &Seat<Wayluck>,
        data: &mut Wayluck,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: InputTime,
    ) {
        match self {
            KeyboardFocus::Surface(s) => {
                KeyboardTarget::key(s, seat, data, key, state, serial, time)
            }
            KeyboardFocus::X11(x, _) => {
                KeyboardTarget::key(&**x, seat, data, key, state, serial, time)
            }
        }
    }

    fn modifiers(
        &self,
        seat: &Seat<Wayluck>,
        data: &mut Wayluck,
        modifiers: ModifiersState,
        serial: Serial,
    ) {
        match self {
            KeyboardFocus::Surface(s) => {
                KeyboardTarget::modifiers(s, seat, data, modifiers, serial)
            }
            KeyboardFocus::X11(x, _) => {
                KeyboardTarget::modifiers(&**x, seat, data, modifiers, serial)
            }
        }
    }
}

impl Wayluck {
    pub fn focus(&mut self, id: Option<WindowId>) {
        let window = id.and_then(|id| self.windows.get(id)).cloned();
        for w in self.windows.by_id.values() {
            w.set_activated(Some(w) == window.as_ref());
            if let Some(t) = w.toplevel().filter(|t| t.is_initial_configure_sent()) {
                t.send_pending_configure();
            }
        }
        self.windows.focused = window.and(id);
        self.taskbars_changed();
        if self
            .layer_focus
            .as_ref()
            .is_some_and(|l| !layers::exclusive(l))
        {
            self.layer_focus = None;
        }
        self.give_keyboard();
    }

    pub fn give_keyboard(&mut self) {
        let focus = match &self.layer_focus {
            Some(layer) => Some(KeyboardFocus::from(layer.wl_surface().clone())),
            None => (self.windows.focused)
                .and_then(|id| self.windows.get(id))
                .and_then(|w| match w.x11_surface() {
                    Some(x11) => KeyboardFocus::x11(x11),
                    None => w.toplevel().map(|t| t.wl_surface().clone().into()),
                }),
        };
        let keyboard = self.seat.get_keyboard().unwrap();
        if keyboard.current_focus() == focus {
            return;
        }
        let menus = self.x_has_keyboard();
        keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
        if self.x_has_keyboard() != menus {
            self.queue_redraw();
            self.repoint();
        }
    }
}
