use crate::{Wayluck, entities::LayerId, layers::look::Look};
use smithay::{
    desktop::{LayerSurface, layer_map_for_output},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::compositor::with_states,
};
use std::{cell::Cell, collections::HashMap};

#[derive(Default)]
pub struct Layers {
    by_id: HashMap<LayerId, LayerSurface>,
    outputs: HashMap<LayerId, Output>,
    pub looks: HashMap<LayerId, Look>,
}

impl Layers {
    pub fn get(&self, id: LayerId) -> Option<&LayerSurface> {
        self.by_id.get(&id)
    }
}

type OnSurface = Cell<Option<LayerId>>;

impl LayerId {
    pub fn of(surface: &WlSurface) -> Option<LayerId> {
        with_states(surface, |s| s.data_map.get::<OnSurface>()?.get())
    }

    pub fn spawn(state: &mut Wayluck, layer: LayerSurface, output: &Output) -> Option<LayerId> {
        if let Err(e) = layer_map_for_output(output).map_layer(&layer) {
            tracing::warn!("a layer surface: {e}");
            return None;
        }
        let id = LayerId::new(&mut state.entities);
        with_states(layer.wl_surface(), |s| {
            s.data_map.insert_if_missing(OnSurface::default);
            s.data_map.get::<OnSurface>().unwrap().set(Some(id));
        });
        state.layers.by_id.insert(id, layer.clone());
        state.layers.outputs.insert(id, output.clone());
        state.wm_layer_added(&layer, output);
        Some(id)
    }

    pub fn deinit(self, state: &mut Wayluck) {
        let output = state.layers.outputs.remove(&self);
        state.layers.looks.remove(&self);
        let Some(layer) = state.layers.by_id.remove(&self) else {
            return;
        };
        with_states(layer.wl_surface(), |s| {
            if let Some(on) = s.data_map.get::<OnSurface>() {
                on.set(None);
            }
        });
        state.wm_layer_closed(self);
        if let Some(output) = output {
            layer_map_for_output(&output).unmap_layer(&layer);
            state.layer_gone(&layer);
            if state.monitors().any(|o| *o == output) {
                state.layers_changed(&output);
            }
        }
    }
}
