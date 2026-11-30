use crate::{Wayluck, entities::windows::Windows};
use smithay::{
    desktop::{WindowSurfaceType, layer_map_for_output},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    wayland::{
        compositor::{SurfaceData, send_surface_state, with_states},
        fractional_scale::{FractionalScaleHandler, with_fractional_scale},
    },
};

impl FractionalScaleHandler for Wayluck {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        if let Some(output) = self.output_for(&surface) {
            with_states(&surface, |states| tell_scale(&surface, states, &output));
        }
    }
}

impl Wayluck {
    fn output_for(&self, surface: &WlSurface) -> Option<Output> {
        let layer_on = self.monitors().find(|o| {
            layer_map_for_output(o)
                .layer_for_surface(surface, WindowSurfaceType::TOPLEVEL)
                .is_some()
        });
        let window_on = (Windows::id_of(surface))
            .and_then(|id| self.windows.get(id))
            .and_then(|w| self.space.outputs_for_element(w).into_iter().next());
        // A new window isn't on one yet so it most likely goes where the pointer is.
        let pointer =
            (self.seat.get_pointer()).and_then(|p| self.monitor_at(p.current_location()).cloned());
        (layer_on.cloned())
            .or(window_on)
            .or(pointer)
            .or_else(|| self.monitors().next().cloned())
    }
}

pub fn tell_scale(surface: &WlSurface, states: &SurfaceData, output: &Output) {
    let scale = output.current_scale();
    send_surface_state(
        surface,
        states,
        scale.integer_scale(),
        output.current_transform(),
    );
    with_fractional_scale(states, |s| s.set_preferred_scale(scale.fractional_scale()));
}
