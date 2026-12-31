mod bindings;
mod layers;
mod outlines;
mod outputs;
pub mod protocol;
pub mod scenes;
mod transaction;
pub mod virtual_output;
mod windows;
pub mod workspace_list;
pub mod workspaces;

pub use bindings::modifier_bits;
pub use windows::FullscreenRequest;

use crate::{
    Wayluck,
    entities::{
        EffectsId, Entity, LayerId, OutlineId, OutputId, SceneId, SeatId, WindowId,
        WindowManagerId, WorkspaceId, windows::Windows,
    },
    render::blur::Strength,
    windows::{Change, EffectsChange, ManagerChange, SeatChange},
};
use bindings::{ButtonBinding, KeyBinding};
use protocol::{
    wayluck_wm_button_binding_v1::WayluckWmButtonBindingV1,
    wayluck_wm_effects_v1::{self, WayluckWmEffectsV1},
    wayluck_wm_key_binding_v1::WayluckWmKeyBindingV1,
    wayluck_wm_manager_v1::{self, WayluckWmManagerV1},
    wayluck_wm_output_v1::WayluckWmOutputV1,
    wayluck_wm_scene_v1::WayluckWmSceneV1,
    wayluck_wm_seat_v1::{self, WayluckWmSeatV1},
    wayluck_wm_transaction_v1,
    wayluck_wm_window_v1::WayluckWmWindowV1,
};
use smithay::{
    desktop::layer_map_for_output,
    output::Output,
    reexports::wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
        backend::ClientId,
    },
};
use std::{cell::RefCell, collections::HashMap};
use transaction::Transaction;

const VERSION: u32 = 1;

#[derive(Default)]
pub struct WmState {
    pub id: Option<WindowManagerId>,
    pub manager: Option<WayluckWmManagerV1>,
    seat: Option<WayluckWmSeatV1>,
    effects: Option<WayluckWmEffectsV1>,
    /// Scenes, workspaces and virtual outputs it made.
    pub owned: Vec<Entity>,
    pub name: Option<String>,
    outputs: HashMap<OutputId, WayluckWmOutputV1>,
    windows: HashMap<WindowId, WayluckWmWindowV1>,
    layers: HashMap<LayerId, layers::WmLayer>,
    bindings: Vec<WayluckWmKeyBindingV1>,
    buttons: Vec<WayluckWmButtonBindingV1>,
    buttons_down: Vec<(u32, WayluckWmButtonBindingV1)>,
    pub pointer_grabbed: bool,
    hovered: Option<WindowId>,
    told: RefCell<Vec<WindowId>>,
}

impl WmState {
    pub fn new(dh: &DisplayHandle) -> Self {
        dh.create_global::<Wayluck, WayluckWmManagerV1, ()>(VERSION, ());
        Self::default()
    }

    fn manager_and_client(&self) -> Option<(WayluckWmManagerV1, Client)> {
        let manager = self.manager.clone()?;
        let client = manager.client()?;
        Some((manager, client))
    }
}

impl GlobalDispatch<WayluckWmManagerV1, ()> for Wayluck {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WayluckWmManagerV1>,
        _global_data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        let manager = data_init.init(resource, ());
        if state.wm.manager.as_ref().is_some_and(|m| m.is_alive()) {
            tracing::warn!("a second window manager tried to bind");
            manager.unavailable();
            return;
        }
        tracing::info!("window manager bound");
        WindowManagerId::spawn(state, manager);
    }
}

impl Dispatch<WayluckWmManagerV1, ()> for Wayluck {
    fn request(
        state: &mut Self,
        _client: &Client,
        manager: &WayluckWmManagerV1,
        request: wayluck_wm_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            wayluck_wm_manager_v1::Request::Transaction { id } => {
                data_init.init(id, Transaction::new(manager));
            }
            wayluck_wm_manager_v1::Request::Name { transaction, name } => {
                if let Some(wm) = state.wm.id {
                    transaction::add(&transaction, Change::Manager(wm, ManagerChange::Name(name)));
                }
            }
            wayluck_wm_manager_v1::Request::PickerOffer {
                transaction,
                scene,
                output,
                name,
            } => {
                let output = outputs::output_of(state, &output);
                if let (Some(wm), Some(output)) = (state.wm.id, output) {
                    let offer = ManagerChange::PickerOffer(scene, output, name);
                    transaction::add(&transaction, Change::Manager(wm, offer));
                }
            }
            wayluck_wm_manager_v1::Request::Scene { id } => {
                let scene = SceneId::spawn(state);
                data_init.init(id, scene);
                if state.wm.manager.as_ref() == Some(manager) {
                    state.wm.owned.push(scene.into());
                }
            }
            wayluck_wm_manager_v1::Request::Outline { id } => {
                let outline = OutlineId::spawn(state);
                data_init.init(id, outline);
                if state.wm.manager.as_ref() == Some(manager) {
                    state.wm.owned.push(outline.into());
                }
            }
            wayluck_wm_manager_v1::Request::Workspace { id } => {
                let workspace = WorkspaceId::new(&mut state.entities);
                let object = data_init.init(id, workspace);
                if state.wm.manager.as_ref() == Some(manager) {
                    state.workspaces.add(workspace, object);
                    state.workspaces_changed();
                    state.wm.owned.push(workspace.into());
                }
            }
            wayluck_wm_manager_v1::Request::VirtualOutput {
                id,
                width,
                height,
                template,
                refresh,
            } => {
                if state.wm.manager.as_ref() != Some(manager) || width <= 0 || height <= 0 {
                    data_init.init(id, None);
                    return;
                }
                let template = template.and_then(|t| outputs::output_of(state, &t));
                let size = (width, height).into();
                let (virtual_id, output) = OutputId::spawn_virtual(state, size, template, refresh);
                let object = data_init.init(id, Some(virtual_id));
                outputs::send_output_state(&object, &output, state);
                state.wm.outputs.insert(virtual_id, object);
                state.wm.owned.push(virtual_id.into());
            }
            wayluck_wm_manager_v1::Request::OwnWindow { id, surface } => {
                let window = Windows::id_of(&surface).filter(|w| {
                    surface.client().as_ref() == manager.client().as_ref()
                        && !state.wm.windows.contains_key(w)
                });
                let Some(window) = window else {
                    manager.post_error(
                        wayluck_wm_manager_v1::Error::NotOwnToplevel,
                        "own_window: not a toplevel of the window manager's own",
                    );
                    return;
                };
                let resource = data_init.init(id, window);
                state.windows.own(window);
                state.wm.windows.insert(window, resource);
            }
            // Handled in destroyed, which also covers the client going away.
            wayluck_wm_manager_v1::Request::Destroy => {}
            wayluck_wm_manager_v1::Request::BindKey {
                id,
                keysym,
                modifiers,
            } => {
                let modifiers = modifiers_of(modifiers);
                let binding = data_init.init(id, KeyBinding { keysym, modifiers });
                if state.wm.manager.as_ref() == Some(manager) {
                    state.wm.bindings.push(binding);
                }
            }
            wayluck_wm_manager_v1::Request::BindButton {
                id,
                button,
                modifiers,
            } => {
                let modifiers = modifiers_of(modifiers);
                let binding = data_init.init(id, ButtonBinding { button, modifiers });
                if state.wm.manager.as_ref() == Some(manager) {
                    state.wm.buttons.push(binding);
                }
            }
        }
    }

    fn destroyed(state: &mut Self, _client: ClientId, manager: &WayluckWmManagerV1, _data: &()) {
        if state.wm.manager.as_ref() == Some(manager)
            && let Some(id) = state.wm.id
        {
            tracing::info!("window manager gone");
            id.despawn(state);
        }
    }
}

fn modifiers_of(modifiers: WEnum<wayluck_wm_manager_v1::Modifiers>) -> u32 {
    match modifiers {
        WEnum::Value(m) => m.bits(),
        WEnum::Unknown(bits) => bits,
    }
}

pub(super) fn id_of(window: &WayluckWmWindowV1) -> WindowId {
    *window
        .data::<WindowId>()
        .expect("window objects are made with their id")
}

pub(super) fn scene_of(scene: &WayluckWmSceneV1) -> SceneId {
    *scene.data::<SceneId>().unwrap()
}

impl Wayluck {
    pub fn wm_announce_all(&mut self) {
        let Some((manager, client)) = self.wm.manager_and_client() else {
            return;
        };
        let dh = self.display_handle.clone();
        let version = manager.version();
        let seat =
            client.create_resource::<WayluckWmSeatV1, _, Wayluck>(&dh, version, self.seat_id);
        if let Ok(seat) = seat {
            manager.seat(&seat);
            self.wm.seat = Some(seat);
        }
        let effects =
            client.create_resource::<WayluckWmEffectsV1, _, Wayluck>(&dh, version, self.effects_id);
        if let Ok(effects) = effects {
            manager.effects(&effects);
            self.wm.effects = Some(effects);
        }
        let outputs: Vec<Output> = self.monitors().cloned().collect();
        for output in outputs {
            self.wm_output_added(&output);
        }
        let layers: Vec<_> = (self.monitors())
            .flat_map(|o| {
                let map = layer_map_for_output(o);
                let layers: Vec<_> = map.layers().cloned().collect();
                layers.into_iter().map(|l| (l, o.clone()))
            })
            .collect();
        for (layer, output) in layers {
            self.wm_layer_added(&layer, &output);
        }
        // Windows that have committed (and X windows); the rest are
        // announced at their first commit.
        // Nothing is shown until it says what (its first transaction).
        self.scenes.show_nothing();
        self.sync_space();
        let ids: Vec<WindowId> = self
            .windows
            .ids()
            .filter(|&id| {
                // An X window is one once it's shown.
                (self.windows.get(id))
                    .is_some_and(|w| w.toplevel().is_none_or(|t| t.is_initial_configure_sent()))
            })
            .collect();
        for id in ids {
            self.wm_window_added(id);
        }
        if let Some(m) = &self.wm.manager {
            m.ready();
        }
    }
}

impl Dispatch<WayluckWmSeatV1, SeatId> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _seat: &WayluckWmSeatV1,
        request: wayluck_wm_seat_v1::Request,
        id: &SeatId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wayluck_wm_seat_v1::Request;
        let (transaction, change) = match request {
            Request::Destroy => return,
            Request::Focus {
                transaction,
                window,
            } => (transaction, SeatChange::Focus(window.as_ref().map(id_of))),
            Request::Keymap {
                transaction,
                model,
                layout,
                variant,
                options,
            } => (
                transaction,
                SeatChange::Keymap([model, layout, variant, options]),
            ),
            Request::Layout { transaction, index } => (transaction, SeatChange::Layout(index)),
            Request::GrabPointer {
                transaction,
                grabbed,
            } => (transaction, SeatChange::GrabPointer(grabbed != 0)),
            Request::WarpPointer { transaction, x, y } => (
                transaction,
                SeatChange::WarpPointer((x as f64, y as f64).into()),
            ),
        };
        transaction::add(&transaction, Change::Seat(*id, change));
    }
}

impl Dispatch<WayluckWmEffectsV1, EffectsId> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _effects: &WayluckWmEffectsV1,
        request: wayluck_wm_effects_v1::Request,
        id: &EffectsId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wayluck_wm_effects_v1::Request;
        let (transaction, change) = match request {
            Request::Destroy => return,
            Request::Curve {
                transaction,
                duration,
                curve,
            } => {
                let Some(setting) = transaction::curve_setting(&transaction, duration, &curve)
                else {
                    return;
                };
                (transaction, EffectsChange::Animation(setting))
            }
            Request::Spring {
                transaction,
                stiffness,
                damping,
            } => {
                let Some(setting) = transaction::spring(&transaction, stiffness, damping) else {
                    return;
                };
                (transaction, EffectsChange::Animation(setting))
            }
            Request::Blur {
                transaction,
                passes,
                offset,
            } => {
                let Some(strength) = Strength::new(passes, offset as f32) else {
                    transaction.post_error(
                        wayluck_wm_transaction_v1::Error::InvalidBlur,
                        "blur passes aren't 1 to 8, or the offset isn't above 0",
                    );
                    return;
                };
                (transaction, EffectsChange::Blur(strength))
            }
        };
        transaction::add(&transaction, Change::Effects(*id, change));
    }
}
