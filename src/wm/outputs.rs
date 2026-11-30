use super::{
    protocol::{
        wayluck_wm_output_v1::{self, WayluckWmOutputV1},
        wayluck_wm_scene_v1::WayluckWmSceneV1,
    },
    scene_of,
    transaction::add,
};
use crate::{Wayluck, entities::OutputId, windows::Change};
use smithay::{
    output::Output,
    reexports::wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, Resource, backend::ClientId,
        protocol::wl_output::WlOutput,
    },
    wayland::output::OutputHandler,
};

impl OutputHandler for Wayluck {
    fn output_bound(&mut self, _output: Output, _wl_output: WlOutput) {
        self.workspace_list_changed();
        self.taskbars_changed();
    }
}

pub type OutputData = Option<OutputId>;

impl Wayluck {
    fn wm_output_object(&self, output: &Output) -> Option<(OutputId, WayluckWmOutputV1)> {
        let (manager, client) = self.wm.manager_and_client()?;
        let id = OutputId::of(output)?;
        let object = client.create_resource::<WayluckWmOutputV1, OutputData, Wayluck>(
            &self.display_handle,
            manager.version(),
            Some(id),
        );
        Some((id, object.ok()?))
    }

    /// A virtual output made to share a workspace, showing scene. false:
    /// there's no window manager to.
    pub fn wm_share_workspace(&mut self, output: &Output, scene: &WayluckWmSceneV1) -> bool {
        let Some((id, object)) = self.wm_output_object(output) else {
            return false;
        };
        if let Some(manager) = &self.wm.manager {
            manager.share_workspace(&object, scene);
        }
        send_output_state(&object, output, self);
        self.wm.outputs.insert(id, object);
        true
    }

    pub fn wm_output_added(&mut self, output: &Output) {
        let Some((id, object)) = self.wm_output_object(output) else {
            return;
        };
        if let Some(manager) = &self.wm.manager {
            manager.output(&object);
        }
        send_output_state(&object, output, self);
        self.wm.outputs.insert(id, object);
    }

    pub fn wm_output_changed(&mut self, output: &Output) {
        let object = OutputId::of(output).and_then(|id| self.wm.outputs.get(&id));
        if let Some(object) = object {
            send_output_state(object, output, self);
        }
    }

    pub fn wm_capture(&self, output: &Output, started: bool) {
        let object = OutputId::of(output).and_then(|id| self.wm.outputs.get(&id));
        match (object, started) {
            (Some(object), true) => object.capture_started(),
            (Some(object), false) => object.capture_stopped(),
            (None, _) => {}
        }
    }
}

pub(super) fn output_of(state: &Wayluck, object: &WayluckWmOutputV1) -> Option<Output> {
    let id = (*object.data::<OutputData>()?)?;
    state.outputs.get(id).cloned()
}

pub(super) fn send_output_state(resource: &WayluckWmOutputV1, output: &Output, state: &Wayluck) {
    resource.name(output.name());
    if let Some(geo) = state.space.output_geometry(output) {
        resource.geometry(geo.loc.x, geo.loc.y, geo.size.w, geo.size.h);
    }
    if let Some(usable) = state.usable(output) {
        resource.usable(usable.loc.x, usable.loc.y, usable.size.w, usable.size.h);
    }
    resource.done();
}

impl Wayluck {
    pub fn wm_output_removed(&mut self, output: &Output) {
        let object = OutputId::of(output).and_then(|id| self.wm.outputs.remove(&id));
        if let Some(object) = object {
            object.destroyed();
        }
    }
}

impl Dispatch<WayluckWmOutputV1, OutputData> for Wayluck {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &WayluckWmOutputV1,
        request: wayluck_wm_output_v1::Request,
        id: &OutputData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        let wayluck_wm_output_v1::Request::Show { transaction, scene } = request else {
            return;
        };
        let Some(id) = *id else {
            return;
        };
        let Some(output) = state.outputs.get(id).cloned() else {
            return;
        };
        add(
            &transaction,
            id,
            Change::Show(output, scene.as_ref().map(scene_of)),
        );
    }

    fn destroyed(state: &mut Self, _client: ClientId, object: &WayluckWmOutputV1, id: &OutputData) {
        let Some(id) = *id else {
            return;
        };
        if state.wm.outputs.get(&id) == Some(object) {
            state.wm.outputs.remove(&id);
        }
        // A virtual output goes with it (a monitor stays).
        if state.outputs.is_virtual(id) {
            id.despawn(state);
        }
    }
}
