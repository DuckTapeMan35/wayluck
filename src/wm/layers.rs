use super::{
    protocol::wayluck_wm_layer_v1::{self, WayluckWmLayerV1},
    transaction::{add, mode_of, spec},
};
use crate::{Wayluck, entities::LayerId, layers::look::LookChange, windows::Change};
use smithay::{
    desktop::LayerSurface,
    output::Output,
    reexports::wayland_server::{
        Client, DataInit, Dispatch, DisplayHandle, Resource, backend::ClientId,
    },
    wayland::shell::wlr_layer::Layer,
};

pub struct WmLayer {
    object: WayluckWmLayerV1,
    told: Layer,
}

impl Wayluck {
    pub fn wm_layer_added(&mut self, layer: &LayerSurface, output: &Output) {
        let Some(id) = LayerId::of(layer.wl_surface()) else {
            return;
        };
        if self.wm.layers.contains_key(&id) {
            return;
        }
        let Some((manager, client)) = self.wm.manager_and_client() else {
            return;
        };
        let Ok(object) = client.create_resource::<WayluckWmLayerV1, LayerId, Wayluck>(
            &self.display_handle,
            manager.version(),
            id,
        ) else {
            return;
        };
        manager.layer(&object);
        object.namespace(layer.namespace().into());
        object.layer(layer_of(layer.layer()));
        let on = crate::entities::OutputId::of(output).and_then(|o| self.wm.outputs.get(&o));
        object.output(on);
        object.done();
        let told = layer.layer();
        self.wm.layers.insert(id, WmLayer { object, told });
    }

    pub fn wm_layer_changed(&mut self, layer: &LayerSurface) {
        let Some(id) = LayerId::of(layer.wl_surface()) else {
            return;
        };
        let Some(wm_layer) = self.wm.layers.get_mut(&id) else {
            return;
        };
        let now = layer.layer();
        if wm_layer.told != now {
            wm_layer.told = now;
            wm_layer.object.layer(layer_of(now));
            wm_layer.object.done();
        }
    }

    pub fn wm_layer_closed(&mut self, id: LayerId) {
        if let Some(wm_layer) = self.wm.layers.remove(&id) {
            wm_layer.object.destroyed();
        }
    }
}

fn layer_of(layer: Layer) -> wayluck_wm_layer_v1::Layer {
    use wayluck_wm_layer_v1::Layer as L;
    match layer {
        Layer::Background => L::Background,
        Layer::Bottom => L::Bottom,
        Layer::Top => L::Top,
        Layer::Overlay => L::Overlay,
    }
}

impl Dispatch<WayluckWmLayerV1, LayerId> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &WayluckWmLayerV1,
        request: wayluck_wm_layer_v1::Request,
        id: &LayerId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wayluck_wm_layer_v1::Request;
        let (transaction, look) = match request {
            Request::Destroy => return,
            Request::Corners {
                transaction,
                radius,
            } => (transaction, LookChange::Corners(radius)),
            Request::Shadow {
                transaction,
                blur,
                spread,
                x,
                y,
                color,
            } => (
                transaction,
                LookChange::Shadow(spec(blur, spread, x, y, color)),
            ),
            Request::Blur { transaction, blur } => (transaction, LookChange::Blur(mode_of(blur))),
        };
        add(&transaction, *id, Change::Layer(*id, look));
    }

    fn destroyed(state: &mut Self, _client: ClientId, object: &WayluckWmLayerV1, id: &LayerId) {
        if state.wm.layers.get(id).is_some_and(|l| l.object == *object) {
            state.wm.layers.remove(id);
        }
    }
}
