use crate::render::Element;
use smithay::{
    backend::renderer::{
        ImportAll, ImportMem, Renderer, Texture,
        element::{Kind, surface::render_elements_from_surface_tree},
    },
    reexports::wayland_server::{Resource, protocol::wl_surface::WlSurface},
    utils::{Logical, Point, Scale},
    wayland::compositor::{SurfaceAttributes, with_states},
};

pub struct DragIcon {
    surface: WlSurface,
    from_pointer: Point<i32, Logical>,
}

impl DragIcon {
    pub fn new(surface: WlSurface) -> Self {
        let mut icon = Self {
            surface: surface.clone(),
            from_pointer: Point::default(),
        };
        // Its client may have committed it before the drag started.
        icon.committed(&surface);
        icon
    }

    pub fn surface(&self) -> Option<&WlSurface> {
        Some(&self.surface).filter(|s| s.is_alive())
    }

    pub fn committed(&mut self, surface: &WlSurface) {
        if *surface != self.surface {
            return;
        }
        // wl_surface.offset moves it from where it was.
        let moved = with_states(surface, |states| {
            let mut attributes = states.cached_state.get::<SurfaceAttributes>();
            attributes.current().buffer_delta.take()
        });
        self.from_pointer += moved.unwrap_or_default();
    }

    pub fn elements<R>(
        &self,
        renderer: &mut R,
        pointer: Point<f64, Logical>,
        scale: Scale<f64>,
    ) -> Vec<Element<R>>
    where
        R: Renderer + ImportAll + ImportMem,
        R::TextureId: Clone + Texture + 'static,
    {
        let Some(surface) = self.surface() else {
            return Vec::new();
        };
        let at = (pointer + self.from_pointer.to_f64()).to_physical_precise_round(scale);
        render_elements_from_surface_tree(renderer, surface, at, scale, 1.0, Kind::Unspecified)
    }
}
