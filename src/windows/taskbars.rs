use crate::{Wayluck, entities::WindowId, windows, wm::FullscreenRequest};
use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::foreign_toplevel::v1::server::{
            zwlr_foreign_toplevel_handle_v1::{self, State, ZwlrForeignToplevelHandleV1},
            zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            backend::ClientId, protocol::wl_output::WlOutput,
        },
    },
    utils::Rectangle,
};

#[derive(Default)]
pub struct Taskbars {
    bound: Vec<Bound>,
}

struct Bound {
    manager: ZwlrForeignToplevelManagerV1,
    windows: Vec<Told>,
}

struct Told {
    id: WindowId,
    handle: ZwlrForeignToplevelHandleV1,
    fresh: bool,
    names: windows::Names,
    states: Vec<State>,
    outputs: Vec<WlOutput>,
    parent: Option<WindowId>,
}

impl Told {
    fn tell_names(&mut self, names: windows::Names) -> bool {
        let mut told = false;
        if self.fresh || self.names.0 != names.0 {
            self.handle.title(names.0.clone().unwrap_or_default());
            told = true;
        }
        if self.fresh || self.names.1 != names.1 {
            self.handle.app_id(names.1.clone().unwrap_or_default());
            told = true;
        }
        self.names = names;
        told
    }

    fn tell_outputs(&mut self, outputs: Vec<WlOutput>) -> bool {
        let mut told = false;
        for output in outputs.iter().filter(|o| !self.outputs.contains(o)) {
            self.handle.output_enter(output);
            told = true;
        }
        for output in self.outputs.iter().filter(|o| !outputs.contains(o)) {
            if output.is_alive() {
                self.handle.output_leave(output);
                told = true;
            }
        }
        self.outputs = outputs;
        told
    }

    fn tell_states(&mut self, states: Vec<State>) -> bool {
        if !self.fresh && self.states == states {
            return false;
        }
        let bytes = (states.iter())
            .flat_map(|s| u32::from(*s).to_ne_bytes())
            .collect();
        self.handle.state(bytes);
        self.states = states;
        true
    }

    fn tell_parent(
        &mut self,
        parent: Option<WindowId>,
        handles: &[(WindowId, ZwlrForeignToplevelHandleV1)],
    ) -> bool {
        // Since version 3.
        let told = self.handle.version() >= 3 && (self.fresh || self.parent != parent);
        if told {
            let handle = parent.and_then(|p| handles.iter().find(|(id, _)| *id == p));
            self.handle.parent(handle.map(|(_, h)| h));
        }
        self.parent = parent;
        told
    }
}

impl Wayluck {
    pub fn taskbars_global(dh: &DisplayHandle) {
        dh.create_global::<Wayluck, ZwlrForeignToplevelManagerV1, _>(3, ());
    }

    pub fn taskbars_changed(&mut self) {
        let mut bound = std::mem::take(&mut self.taskbars.bound);
        for b in &mut bound {
            self.tell_taskbar(b);
        }
        self.taskbars.bound = bound;
    }

    fn tell_taskbar(&self, b: &mut Bound) {
        let Some(client) = b.manager.client() else {
            return;
        };
        let listed: Vec<WindowId> = self.listed().collect();
        for &id in &listed {
            if !b.windows.iter().any(|t| t.id == id) {
                b.windows
                    .extend(self.taskbar_handle(&b.manager, &client, id));
            }
        }
        let handles: Vec<(WindowId, ZwlrForeignToplevelHandleV1)> = (b.windows.iter())
            .map(|t| (t.id, t.handle.clone()))
            .collect();
        for t in &mut b.windows {
            let Some(window) = self.windows.get(t.id) else {
                continue;
            };
            let outputs = (self.outputs_of(t.id).iter())
                .flat_map(|o| o.client_outputs(&client))
                .collect();
            let told = [
                t.tell_names(windows::names(window)),
                t.tell_outputs(outputs),
                t.tell_states(self.taskbar_states(t.id, t.handle.version())),
                t.tell_parent(self.windows.parent(t.id), &handles),
            ];
            t.fresh = false;
            if told.contains(&true) {
                t.handle.done();
            }
        }
        // Windows gone: closed.
        b.windows.retain(|t| {
            if listed.contains(&t.id) {
                return true;
            }
            t.handle.closed();
            false
        });
    }

    fn taskbar_handle(
        &self,
        manager: &ZwlrForeignToplevelManagerV1,
        client: &Client,
        id: WindowId,
    ) -> Option<Told> {
        let handle = client
            .create_resource::<ZwlrForeignToplevelHandleV1, WindowId, Wayluck>(
                &self.display_handle,
                manager.version(),
                id,
            )
            .ok()?;
        manager.toplevel(&handle);
        Some(Told {
            id,
            handle,
            fresh: true,
            names: (None, None),
            states: Vec::new(),
            outputs: Vec::new(),
            parent: None,
        })
    }

    fn taskbar_states(&self, id: WindowId, version: u32) -> Vec<State> {
        let mut states = Vec::new();
        if self.windows.focused == Some(id) {
            states.push(State::Activated);
        }
        if self.windows.is_fullscreen(id) {
            // Since version 2.
            if version >= 2 {
                states.push(State::Fullscreen);
            }
        } else if self.covers_usable(id) {
            states.push(State::Maximized);
        }
        states
    }

    fn covers_usable(&self, id: WindowId) -> bool {
        let Some(window) = self.windows.get(id) else {
            return false;
        };
        // At the size it's placed at, not the one drawn: a client still
        // catching up (placed instantly) is already what it's made.
        let (Some(at), Some((_, placed))) = (
            self.space.element_geometry(window),
            self.windows.placed.get(&id),
        ) else {
            return false;
        };
        let rect = Rectangle::new(at.loc, placed.size);
        let outputs = self.outputs_of(id);
        let usable = outputs.first().and_then(|o| self.usable(o));
        usable.is_some_and(|usable| rect.contains_rect(usable))
    }

    fn outputs_of(&self, id: WindowId) -> Vec<Output> {
        let window = self.windows.get(id);
        let Some(rect) = window.and_then(|w| self.space.element_geometry(w)) else {
            return Vec::new();
        };
        (self.space.outputs())
            .filter(|o| !self.is_virtual(o))
            .filter(|o| {
                self.space
                    .output_geometry(o)
                    .is_some_and(|g| g.overlaps(rect))
            })
            .cloned()
            .collect()
    }
}

impl GlobalDispatch<ZwlrForeignToplevelManagerV1, ()> for Wayluck {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZwlrForeignToplevelManagerV1>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        let mut bound = Bound {
            manager,
            windows: Vec::new(),
        };
        state.tell_taskbar(&mut bound);
        state.taskbars.bound.push(bound);
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Wayluck {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ZwlrForeignToplevelManagerV1,
        request: zwlr_foreign_toplevel_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            state.taskbars.bound.retain(|b| &b.manager != manager);
            manager.finished();
        }
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        manager: &ZwlrForeignToplevelManagerV1,
        _: &(),
    ) {
        state.taskbars.bound.retain(|b| &b.manager != manager);
    }
}

impl Dispatch<ZwlrForeignToplevelHandleV1, WindowId> for Wayluck {
    fn request(
        state: &mut Self,
        _client: &Client,
        _handle: &ZwlrForeignToplevelHandleV1,
        request: zwlr_foreign_toplevel_handle_v1::Request,
        id: &WindowId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use zwlr_foreign_toplevel_handle_v1::Request;
        match request {
            Request::Activate { .. } => state.wm_activate_request(*id),
            Request::SetFullscreen { output } => {
                let output = output.as_ref().and_then(Output::from_resource);
                state.wm_fullscreen_request(*id, FullscreenRequest::On(output));
            }
            Request::UnsetFullscreen => {
                state.wm_fullscreen_request(*id, FullscreenRequest::Off);
            }
            // Asking the client, as the window manager would: it may close.
            Request::Close => state.close_window(*id),
            // The window manager has no say asked of it for these (yet).
            _ => {}
        }
    }
}
