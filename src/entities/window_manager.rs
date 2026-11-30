use crate::{
    Wayluck,
    entities::{Entity, WindowManagerId},
    wm::{WmState, protocol::wayluck_wm_manager_v1::WayluckWmManagerV1},
};

impl WindowManagerId {
    pub fn spawn(state: &mut Wayluck, manager: WayluckWmManagerV1) -> WindowManagerId {
        let id = WindowManagerId::new(&mut state.entities);
        state.wm.id = Some(id);
        state.wm.manager = Some(manager);
        state.wm_announce_all();
        id
    }

    pub fn deinit(self, state: &mut Wayluck) {
        let owned: Vec<Entity> = std::mem::take(&mut state.wm.owned);
        state.wm = WmState::default();
        for entity in owned {
            state.despawn(entity);
        }
        state.windows.forget_animations();
        state.configure_waiting();
        state.show_all_pending();
        state.show_own_scene();
        state.x_name_changed();
        state.workspaces_changed();
    }
}
