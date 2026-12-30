mod control;
mod drag_icon;

use crate::Wayluck;
pub use drag_icon::DragIcon;
use smithay::{
    input::{
        Seat,
        dnd::{DnDGrab, DndGrabHandler, DndTarget, GrabType, Source},
        pointer::Focus,
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Serial},
    wayland::selection::{
        SelectionHandler, SelectionSource, SelectionTarget,
        data_device::{DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler},
    },
};
use std::os::fd::OwnedFd;

impl SelectionHandler for Wayluck {
    /// A selection set from X; Wayland clients' carry their own data.
    type SelectionUserData = ();

    /// A Wayland client set the clipboard (or primary selection), or
    /// cleared it: X's side follows, for X programs to paste once one has
    /// the keyboard.
    fn new_selection(
        &mut self,
        ty: SelectionTarget,
        source: Option<SelectionSource>,
        _seat: Seat<Self>,
    ) {
        self.wayland_selection_set(ty, source.map(|s| s.mime_types()));
    }

    /// A Wayland client pastes what an X program copied: X's side hands
    /// it over.
    fn send_selection(
        &mut self,
        ty: SelectionTarget,
        mime_type: String,
        fd: OwnedFd,
        _seat: Seat<Self>,
        _user_data: &(),
    ) {
        if let Some(xwm) = self.xwm.as_mut()
            && let Err(e) = xwm.send_selection(ty, mime_type, fd)
        {
            tracing::warn!("X: can't hand over the {ty:?} selection: {e}");
        }
    }
}

impl DataDeviceHandler for Wayluck {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

/// A client started dragging something with the pointer: smithay carries it
/// to wherever it's dropped. Without a pointer grab to go with it
/// (touch: wayluck has none), it's cancelled.
impl WaylandDndGrabHandler for Wayluck {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        let pointer = seat.get_pointer();
        let start = pointer.as_ref().and_then(|p| p.grab_start_data());
        let (GrabType::Pointer, Some(pointer), Some(start)) = (type_, pointer, start) else {
            return source.cancel();
        };
        let grab = DnDGrab::new_pointer(&self.display_handle, start, source, seat);
        pointer.set_grab(self, grab, serial, Focus::Keep);
        // Only now: the grab before it, if a drag too, took its own away.
        self.drag_icon = icon.map(DragIcon::new);
        self.queue_redraw();
    }
}

impl DndGrabHandler for Wayluck {
    fn dropped(
        &mut self,
        _target: Option<DndTarget<'_, Self>>,
        _validated: bool,
        _seat: Seat<Self>,
        _location: Point<f64, Logical>,
    ) {
        self.drag_icon = None;
        self.queue_redraw();
    }

    fn cancelled(&mut self, _seat: Seat<Self>, _location: Point<f64, Logical>) {
        self.drag_icon = None;
        self.queue_redraw();
    }
}
