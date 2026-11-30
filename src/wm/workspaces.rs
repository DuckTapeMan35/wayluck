use super::{
    outputs::output_of,
    protocol::wayluck_wm_workspace_v1::{self, WayluckWmWorkspaceV1},
    transaction::add,
};
use crate::{
    Wayluck,
    entities::{
        WorkspaceId,
        workspaces::{State, WorkspaceChange},
    },
    windows::Change,
};
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, Resource, WEnum, backend::ClientId,
};

impl Wayluck {
    pub fn workspaces_changed(&mut self) {
        self.x_workspaces_changed();
        self.workspace_list_changed();
    }

    pub fn wm_workspace_activate_request(&self, id: WorkspaceId) {
        if let Some(object) = self.workspaces.object(id) {
            object.activate_request();
        }
    }
}

pub(super) fn workspace_of(workspace: &WayluckWmWorkspaceV1) -> WorkspaceId {
    *workspace.data::<WorkspaceId>().unwrap()
}

impl Dispatch<WayluckWmWorkspaceV1, WorkspaceId> for Wayluck {
    fn request(
        state: &mut Self,
        _client: &Client,
        _workspace: &WayluckWmWorkspaceV1,
        request: wayluck_wm_workspace_v1::Request,
        id: &WorkspaceId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wayluck_wm_workspace_v1::Request;
        let (transaction, change) = match request {
            Request::Destroy => return,
            Request::Name { transaction, name } => (transaction, WorkspaceChange::Name(name)),
            Request::Output {
                transaction,
                output,
            } => {
                let output = output.and_then(|o| output_of(state, &o));
                (transaction, WorkspaceChange::Output(output))
            }
            Request::State { transaction, state } => {
                (transaction, WorkspaceChange::State(state_of(state)))
            }
        };
        add(&transaction, *id, Change::Workspace(*id, change));
    }

    /// It's no longer listed; windows on it are on none.
    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        _workspace: &WayluckWmWorkspaceV1,
        id: &WorkspaceId,
    ) {
        id.despawn(state);
    }
}

fn state_of(state: WEnum<wayluck_wm_workspace_v1::State>) -> State {
    use wayluck_wm_workspace_v1::State as Bits;
    let bits = match state {
        WEnum::Value(bits) => bits,
        WEnum::Unknown(bits) => Bits::from_bits_truncate(bits),
    };
    State {
        active: bits.contains(Bits::Active),
        urgent: bits.contains(Bits::Urgent),
        hidden: bits.contains(Bits::Hidden),
    }
}
