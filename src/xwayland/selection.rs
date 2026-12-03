use crate::Wayluck;
use smithay::wayland::selection::{
    SelectionTarget,
    data_device::{
        clear_data_device_selection, current_data_device_selection_userdata,
        request_data_device_client_selection, set_data_device_selection,
    },
    primary_selection::{
        clear_primary_selection, current_primary_selection_userdata,
        request_primary_client_selection, set_primary_selection,
    },
};
use std::os::fd::OwnedFd;

#[derive(Default)]
pub struct WaylandSelections {
    clipboard: Option<Vec<String>>,
    primary: Option<Vec<String>>,
}

impl WaylandSelections {
    fn of(&mut self, ty: SelectionTarget) -> &mut Option<Vec<String>> {
        match ty {
            SelectionTarget::Clipboard => &mut self.clipboard,
            SelectionTarget::Primary => &mut self.primary,
        }
    }
}

impl Wayluck {
    pub fn wayland_selection_set(&mut self, ty: SelectionTarget, mime_types: Option<Vec<String>>) {
        *self.wayland_selections.of(ty) = mime_types.clone();
        if let Some(xwm) = self.xwm.as_mut()
            && let Err(e) = xwm.new_selection(ty, mime_types)
        {
            tracing::warn!("X: can't take the {ty:?} selection: {e}");
        }
    }
}

pub(super) fn ready(state: &mut Wayluck) {
    for ty in [SelectionTarget::Clipboard, SelectionTarget::Primary] {
        let mime_types = state.wayland_selections.of(ty).clone();
        if mime_types.is_some() {
            state.wayland_selection_set(ty, mime_types);
        }
    }
}

pub(super) fn may_paste(state: &Wayluck, selection: SelectionTarget) -> bool {
    let allowed = state.x_has_keyboard();
    if !allowed {
        tracing::info!(
            "X: refused to paste the {selection:?} selection (no X window has the keyboard)"
        );
    }
    allowed
}

pub(super) fn paste(
    state: &mut Wayluck,
    selection: SelectionTarget,
    mime_type: String,
    fd: OwnedFd,
) {
    let sent = match selection {
        SelectionTarget::Clipboard => {
            request_data_device_client_selection(&state.seat, mime_type, fd).is_ok()
        }
        SelectionTarget::Primary => {
            request_primary_client_selection(&state.seat, mime_type, fd).is_ok()
        }
    };
    if !sent {
        tracing::debug!("X: nothing to paste from the {selection:?} selection");
    }
}

pub(super) fn copied(state: &mut Wayluck, selection: SelectionTarget, mime_types: Vec<String>) {
    if !state.x_has_keyboard() {
        return tracing::info!(
            "X: refused to set the {selection:?} selection (no X window has the keyboard)"
        );
    }
    // Wayland's side is X's now: no Wayland client's to tell X of.
    *state.wayland_selections.of(selection) = None;
    let dh = &state.display_handle;
    match selection {
        SelectionTarget::Clipboard => set_data_device_selection(dh, &state.seat, mime_types, ()),
        SelectionTarget::Primary => set_primary_selection(dh, &state.seat, mime_types, ()),
    }
}

pub(super) fn cleared(state: &mut Wayluck, selection: SelectionTarget) {
    let dh = &state.display_handle;
    match selection {
        SelectionTarget::Clipboard => {
            if current_data_device_selection_userdata(&state.seat).is_some() {
                clear_data_device_selection(dh, &state.seat);
            }
        }
        SelectionTarget::Primary => {
            if current_primary_selection_userdata(&state.seat).is_some() {
                clear_primary_selection(dh, &state.seat);
            }
        }
    }
}
