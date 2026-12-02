use crate::{
    Wayluck,
    entities::{
        WorkspaceId,
        workspaces::{State, Workspace},
    },
};
use smithay::{
    output::Output,
    reexports::{
        wayland_protocols::ext::workspace::v1::server::{
            ext_workspace_group_handle_v1::{self, ExtWorkspaceGroupHandleV1, GroupCapabilities},
            ext_workspace_handle_v1::{self, ExtWorkspaceHandleV1, WorkspaceCapabilities},
            ext_workspace_manager_v1::{self, ExtWorkspaceManagerV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            backend::ClientId, protocol::wl_output::WlOutput,
        },
    },
};
use std::sync::Mutex;

/// Every client's view of the workspaces.
#[derive(Default)]
pub struct WorkspaceList {
    bound: Vec<Bound>,
}

struct Bound {
    manager: ExtWorkspaceManagerV1,
    groups: Vec<Group>,
    workspaces: Vec<Told>,
}

struct Group {
    output: Option<Output>,
    handle: ExtWorkspaceGroupHandleV1,
    entered: Vec<WlOutput>,
}

struct Told {
    id: WorkspaceId,
    handle: ExtWorkspaceHandleV1,
    name: String,
    state: State,
    number: u32,
    group: Option<Option<Output>>,
}

#[derive(Default)]
pub struct Asked(Mutex<Vec<WorkspaceId>>);

pub struct Handle {
    id: WorkspaceId,
    manager: ExtWorkspaceManagerV1,
}

impl Wayluck {
    pub fn workspace_list_global(dh: &DisplayHandle) {
        dh.create_global::<Wayluck, ExtWorkspaceManagerV1, _>(1, ());
    }

    pub fn workspace_list_changed(&mut self) {
        let mut bound = std::mem::take(&mut self.workspace_list.bound);
        for b in &mut bound {
            self.tell(b);
        }
        self.workspace_list.bound = bound;
    }

    fn tell(&self, b: &mut Bound) {
        let Some(client) = b.manager.client() else {
            return;
        };
        let mut keys: Vec<Option<Output>> = Vec::new();
        for workspace in self.workspaces.iter() {
            if !keys.contains(&workspace.output) {
                keys.push(workspace.output.clone());
            }
        }
        let told = [
            self.add_groups(&client, b, &keys),
            self.tell_group_outputs(&client, b),
            self.tell_workspaces(&client, b),
            self.remove_gone(b, &keys),
        ];
        if told.contains(&true) {
            b.manager.done();
        }
    }

    fn add_groups(&self, client: &Client, b: &mut Bound, keys: &[Option<Output>]) -> bool {
        let mut told = false;
        for key in keys {
            if b.groups.iter().any(|g| &g.output == key) {
                continue;
            }
            let Some(handle) = self.new_resource::<ExtWorkspaceGroupHandleV1, _>(client, b, ())
            else {
                continue;
            };
            b.manager.workspace_group(&handle);
            handle.capabilities(GroupCapabilities::empty());
            b.groups.push(Group {
                output: key.clone(),
                handle,
                entered: Vec::new(),
            });
            told = true;
        }
        told
    }

    fn tell_group_outputs(&self, client: &Client, b: &mut Bound) -> bool {
        let mut told = false;
        for group in &mut b.groups {
            let outputs: Vec<Output> = match &group.output {
                Some(output) => vec![output.clone()],
                None => (self.space.outputs())
                    .filter(|o| !self.is_virtual(o))
                    .cloned()
                    .collect(),
            };
            let wanted: Vec<WlOutput> = (outputs.iter())
                .flat_map(|o| o.client_outputs(client))
                .collect();
            for output in wanted.iter().filter(|o| !group.entered.contains(o)) {
                group.handle.output_enter(output);
                told = true;
            }
            for output in group.entered.iter().filter(|o| !wanted.contains(o)) {
                if output.is_alive() {
                    group.handle.output_leave(output);
                    told = true;
                }
            }
            group.entered = wanted;
        }
        told
    }

    fn tell_workspaces(&self, client: &Client, b: &mut Bound) -> bool {
        let mut told = false;
        for (number, workspace) in self.workspaces.iter().enumerate() {
            let number = number as u32;
            let at = match b.workspaces.iter().position(|t| t.id == workspace.id) {
                Some(at) => at,
                None => match self.announce(client, b, workspace, number) {
                    Some(at) => {
                        told = true;
                        at
                    }
                    None => continue,
                },
            };
            told |= retell(&mut b.workspaces[at], &b.groups, workspace, number);
        }
        told
    }

    fn announce(
        &self,
        client: &Client,
        b: &mut Bound,
        workspace: &Workspace,
        number: u32,
    ) -> Option<usize> {
        let data = Handle {
            id: workspace.id,
            manager: b.manager.clone(),
        };
        let handle = self.new_resource::<ExtWorkspaceHandleV1, _>(client, b, data)?;
        b.manager.workspace(&handle);
        handle.capabilities(WorkspaceCapabilities::Activate);
        handle.name(workspace.name.clone());
        handle.coordinates(number.to_ne_bytes().to_vec());
        handle.state(bits(workspace.state));
        b.workspaces.push(Told {
            id: workspace.id,
            handle,
            name: workspace.name.clone(),
            state: workspace.state,
            number,
            group: None,
        });
        Some(b.workspaces.len() - 1)
    }

    fn remove_gone(&self, b: &mut Bound, keys: &[Option<Output>]) -> bool {
        let mut told = false;
        b.workspaces.retain(|t| {
            if self.workspaces.exists(t.id) {
                return true;
            }
            if let Some(group) = group_of(&b.groups, t) {
                group.handle.workspace_leave(&t.handle);
            }
            t.handle.removed();
            told = true;
            false
        });
        b.groups.retain(|g| {
            if keys.contains(&g.output) {
                return true;
            }
            g.handle.removed();
            told = true;
            false
        });
        told
    }

    fn new_resource<I, D>(&self, client: &Client, b: &Bound, data: D) -> Option<I>
    where
        I: Resource + 'static,
        D: Send + Sync + 'static,
        Wayluck: Dispatch<I, D>,
    {
        let version = b.manager.version();
        (client.create_resource::<I, D, Wayluck>(&self.display_handle, version, data)).ok()
    }
}

fn retell(t: &mut Told, groups: &[Group], workspace: &Workspace, number: u32) -> bool {
    let mut told = false;
    if t.name != workspace.name {
        t.handle.name(workspace.name.clone());
        t.name = workspace.name.clone();
        told = true;
    }
    if t.number != number {
        t.handle.coordinates(number.to_ne_bytes().to_vec());
        t.number = number;
        told = true;
    }
    if t.state != workspace.state {
        t.handle.state(bits(workspace.state));
        t.state = workspace.state;
        told = true;
    }
    if t.group.as_ref() != Some(&workspace.output) {
        if let Some(group) = group_of(groups, t) {
            group.handle.workspace_leave(&t.handle);
        }
        if let Some(group) = groups.iter().find(|g| g.output == workspace.output) {
            group.handle.workspace_enter(&t.handle);
        }
        t.group = Some(workspace.output.clone());
        told = true;
    }
    told
}

fn group_of<'a>(groups: &'a [Group], t: &Told) -> Option<&'a Group> {
    let output = t.group.as_ref()?;
    groups.iter().find(|g| &g.output == output)
}

fn bits(state: State) -> ext_workspace_handle_v1::State {
    let mut bits = ext_workspace_handle_v1::State::empty();
    bits.set(ext_workspace_handle_v1::State::Active, state.active);
    bits.set(ext_workspace_handle_v1::State::Urgent, state.urgent);
    bits.set(ext_workspace_handle_v1::State::Hidden, state.hidden);
    bits
}

impl GlobalDispatch<ExtWorkspaceManagerV1, ()> for Wayluck {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ExtWorkspaceManagerV1>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, Asked::default());
        let mut bound = Bound {
            manager,
            groups: Vec::new(),
            workspaces: Vec::new(),
        };
        state.tell(&mut bound);
        state.workspace_list.bound.push(bound);
    }
}

impl Dispatch<ExtWorkspaceManagerV1, Asked> for Wayluck {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &ExtWorkspaceManagerV1,
        request: ext_workspace_manager_v1::Request,
        asked: &Asked,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            // The window manager hears what's asked, and decides.
            ext_workspace_manager_v1::Request::Commit => {
                let ids = std::mem::take(&mut *asked.0.lock().unwrap());
                for id in ids {
                    state.wm_workspace_activate_request(id);
                }
            }
            ext_workspace_manager_v1::Request::Stop => {
                state.workspace_list.bound.retain(|b| &b.manager != manager);
                manager.finished();
            }
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _client: ClientId, manager: &ExtWorkspaceManagerV1, _: &Asked) {
        state.workspace_list.bound.retain(|b| &b.manager != manager);
    }
}

impl Dispatch<ExtWorkspaceHandleV1, Handle> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _handle: &ExtWorkspaceHandleV1,
        request: ext_workspace_handle_v1::Request,
        data: &Handle,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let ext_workspace_handle_v1::Request::Activate = request
            && let Some(asked) = data.manager.data::<Asked>()
        {
            asked.0.lock().unwrap().push(data.id);
        }
    }
}

impl Dispatch<ExtWorkspaceGroupHandleV1, ()> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _group: &ExtWorkspaceGroupHandleV1,
        _request: ext_workspace_group_handle_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}
