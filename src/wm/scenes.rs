use super::{
    protocol::wayluck_wm_scene_v1::{self, WayluckWmSceneV1},
    transaction::add,
};
use crate::{
    Wayluck,
    entities::{SceneId, WindowId},
    render::{argb, rounded::Outline},
    windows::{Change, SceneChange},
};
use smithay::{
    reexports::wayland_server::{Client, DataInit, Dispatch, DisplayHandle, backend::ClientId},
    utils::{Logical, Point, Rectangle},
};
use std::collections::HashSet;

impl Wayluck {
    pub fn sync_space(&mut self) {
        let mut placed = Vec::new();
        let mut seen = HashSet::new();
        for output in self.space.outputs() {
            let Some((_, id)) = self.scenes.shown.iter().find(|(o, _)| o == output) else {
                continue;
            };
            let (Some(scene), Some(area)) =
                (self.scenes.get(*id), self.space.output_geometry(output))
            else {
                continue;
            };
            if !seen.insert(*id) {
                continue; // drawn there too, but on the space once
            }
            for (window, at) in scene.windows() {
                if let Some(w) = self.windows.get(window) {
                    placed.push((w.clone(), area.loc + at, self.windows.placed_size(window)));
                }
            }
        }
        let gone: Vec<_> = (self.space.elements())
            .filter(|w| !placed.iter().any(|(p, _, _)| p == *w))
            .cloned()
            .collect();
        for window in gone {
            self.space.unmap_elem(&window);
        }
        // Each mapped on top of the last: the order is the stacking.
        for (window, at, size) in placed {
            // An X client hears where its window is: X has one screen for
            // all outputs, and places its menus and tooltips by it.
            if let Some(x11) = window.x11_surface()
                && x11.last_configure().loc != at
            {
                let size = size.unwrap_or(x11.last_configure().size);
                if let Err(e) = x11.configure(Rectangle::new(at, size)) {
                    tracing::debug!("X: can't move window {}: {e}", x11.window_id());
                }
            }
            self.space.map_element(window, at, false);
        }
        self.queue_redraw();
    }

    pub fn show_own_scene(&mut self) {
        let own = self.own_scene;
        let first = self.space.outputs().next().cloned();
        let origin = (first.as_ref())
            .and_then(|o| self.space.output_geometry(o))
            .map_or_else(Point::default, |g| g.loc);
        let ids: Vec<WindowId> = self.windows.ids().collect();
        for (n, id) in ids.into_iter().enumerate() {
            let at = (self.windows.get(id))
                .and_then(|w| self.space.element_location(w))
                .map_or_else(|| cascade(n), |loc| loc - origin);
            self.scenes.place(own, id, at);
        }
        self.scenes.show_nothing();
        if let Some(first) = first {
            self.scenes.show(&first, Some(own));
        }
        self.sync_space();
    }
}

pub fn cascade(n: usize) -> Point<i32, Logical> {
    let step = 40 * n as i32;
    (step, step).into()
}

impl Dispatch<WayluckWmSceneV1, SceneId> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _scene: &WayluckWmSceneV1,
        request: wayluck_wm_scene_v1::Request,
        id: &SceneId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wayluck_wm_scene_v1::Request;
        let id = *id;
        let (transaction, change) = match request {
            Request::Destroy => return,
            Request::Size {
                transaction,
                width,
                height,
            } => (transaction, SceneChange::Size((width, height).into())),
            Request::Outlines { transaction } => (transaction, SceneChange::Outlines),
            Request::Outline {
                transaction,
                x,
                y,
                width,
                height,
                clip_x,
                clip_y,
                clip_width,
                clip_height,
                line_width,
                color,
                radius,
            } => {
                let outline = Outline {
                    rect: Rectangle::new((x, y).into(), (width, height).into()),
                    clip: Rectangle::new((clip_x, clip_y).into(), (clip_width, clip_height).into()),
                    width: line_width,
                    color: argb(color).components(),
                    radius,
                };
                (transaction, SceneChange::Outline(outline))
            }
        };
        add(&transaction, Change::Scene(id, change));
    }

    fn destroyed(state: &mut Self, _client: ClientId, _scene: &WayluckWmSceneV1, id: &SceneId) {
        id.despawn(state);
    }
}
