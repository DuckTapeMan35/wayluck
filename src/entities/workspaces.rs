use crate::{
    Wayluck, entities::WorkspaceId, wm::protocol::wayluck_wm_workspace_v1::WayluckWmWorkspaceV1,
};
use smithay::output::Output;

impl WorkspaceId {
    pub fn deinit(self, state: &mut Wayluck) {
        if state.workspaces.exists(self) {
            state.workspaces.remove(self);
            state.workspaces_changed();
        }
    }
}

/// What a workspace is said to be.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct State {
    pub active: bool,
    pub urgent: bool,
    pub hidden: bool,
}

pub struct Workspace {
    pub id: WorkspaceId,
    object: WayluckWmWorkspaceV1,
    pub name: String,
    pub output: Option<Output>,
    pub state: State,
}

pub enum WorkspaceChange {
    Name(String),
    Output(Option<Output>),
    State(State),
}

#[derive(Default)]
pub struct Workspaces {
    listed: Vec<Workspace>,
}

impl Workspaces {
    pub fn add(&mut self, id: WorkspaceId, object: WayluckWmWorkspaceV1) {
        self.listed.push(Workspace {
            id,
            object,
            name: String::new(),
            output: None,
            state: State::default(),
        });
    }

    fn remove(&mut self, id: WorkspaceId) {
        self.listed.retain(|w| w.id != id);
    }

    pub fn exists(&self, id: WorkspaceId) -> bool {
        self.listed.iter().any(|w| w.id == id)
    }

    pub fn index(&self, id: WorkspaceId) -> Option<usize> {
        self.listed.iter().position(|w| w.id == id)
    }

    pub fn change(&mut self, id: WorkspaceId, change: WorkspaceChange) {
        let Some(workspace) = self.listed.iter_mut().find(|w| w.id == id) else {
            return;
        };
        match change {
            WorkspaceChange::Name(name) => workspace.name = name,
            WorkspaceChange::Output(output) => workspace.output = output,
            WorkspaceChange::State(state) => workspace.state = state,
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Workspace> {
        self.listed.iter()
    }

    pub fn at(&self, index: usize) -> Option<WorkspaceId> {
        self.listed.get(index).map(|w| w.id)
    }

    pub fn object(&self, id: WorkspaceId) -> Option<&WayluckWmWorkspaceV1> {
        let found = self.listed.iter().find(|w| w.id == id);
        found.map(|w| &w.object)
    }
}
