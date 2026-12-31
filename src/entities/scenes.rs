use crate::{
    Wayluck,
    entities::{SceneId, WindowId},
    render::rounded::Outline,
};
use smithay::{
    backend::renderer::gles::element::PixelShaderElement,
    output::Output,
    utils::{Logical, Point, Size},
};
use std::collections::HashMap;

impl SceneId {
    pub fn spawn(state: &mut Wayluck) -> SceneId {
        let id = SceneId::new(&mut state.entities);
        state.scenes.insert(id);
        id
    }

    pub fn deinit(self, state: &mut Wayluck) {
        state.scenes.remove(self);
        state.loop_handle.insert_idle(|state| state.sync_space());
    }
}

#[derive(Default)]
pub struct Scene {
    pub size: Size<i32, Logical>,
    pub outlines: Vec<Outline>,
    pub drawn_outlines: Vec<(Outline, PixelShaderElement)>,
    leaving: Vec<WindowId>,
    stack: Vec<(WindowId, Point<i32, Logical>)>,
}

impl Scene {
    pub fn windows(&self) -> impl DoubleEndedIterator<Item = (WindowId, Point<i32, Logical>)> + '_ {
        self.stack.iter().copied()
    }

    pub fn leaving(&self) -> impl DoubleEndedIterator<Item = WindowId> + '_ {
        self.leaving.iter().copied()
    }
}

#[derive(Default)]
pub struct Scenes {
    by_id: HashMap<SceneId, Scene>,
    of: HashMap<WindowId, SceneId>,
    pub shown: Vec<(Output, SceneId)>,
}

impl Scenes {
    pub fn insert(&mut self, id: SceneId) {
        self.by_id.insert(id, Scene::default());
    }

    fn remove(&mut self, id: SceneId) {
        if let Some(scene) = self.by_id.remove(&id) {
            for window in scene.stack.iter().map(|(w, _)| w).chain(&scene.leaving) {
                self.of.remove(window);
            }
        }
        self.shown.retain(|(_, s)| *s != id);
    }

    pub fn get(&self, id: SceneId) -> Option<&Scene> {
        self.by_id.get(&id)
    }

    pub fn exists(&self, id: SceneId) -> bool {
        self.by_id.contains_key(&id)
    }

    pub fn numbered(&self, number: u32) -> Option<SceneId> {
        self.by_id
            .keys()
            .copied()
            .find(|id| u32::from(*id) == number)
    }

    pub fn place(&mut self, scene: SceneId, window: WindowId, at: Point<i32, Logical>) {
        self.take_out(window);
        if let Some(s) = self.by_id.get_mut(&scene) {
            s.stack.push((window, at));
            self.of.insert(window, scene);
        }
    }

    pub fn take_out(&mut self, window: WindowId) {
        if let Some(scene) = self.of.remove(&window)
            && let Some(s) = self.by_id.get_mut(&scene)
        {
            s.stack.retain(|(w, _)| *w != window);
            s.leaving.retain(|w| *w != window);
        }
    }

    pub fn leave(&mut self, window: WindowId) {
        if let Some(scene) = self.of.get(&window)
            && let Some(s) = self.by_id.get_mut(scene)
        {
            s.stack.retain(|(w, _)| *w != window);
            s.leaving.push(window);
        }
    }

    pub fn is_leaving(&self, scene: SceneId, window: WindowId) -> bool {
        (self.by_id.get(&scene)).is_some_and(|s| s.leaving.contains(&window))
    }

    pub fn take_out_gone(&mut self, going: impl Fn(WindowId) -> bool) {
        for scene in self.by_id.values_mut() {
            scene.leaving.retain(|w| {
                let stays = going(*w);
                if !stays {
                    self.of.remove(w);
                }
                stays
            });
        }
    }

    pub fn raise(&mut self, window: WindowId) {
        let Some(&scene) = self.of.get(&window) else {
            return;
        };
        let at = (self.by_id.get(&scene))
            .and_then(|s| s.stack.iter().find(|(w, _)| *w == window))
            .map(|(_, at)| *at);
        if let Some(at) = at {
            self.place(scene, window, at);
        }
    }

    pub fn set_size(&mut self, scene: SceneId, size: Size<i32, Logical>) {
        if let Some(s) = self.by_id.get_mut(&scene) {
            s.size = size;
        }
    }

    pub fn clear_outlines(&mut self, scene: SceneId) {
        if let Some(s) = self.by_id.get_mut(&scene) {
            s.outlines.clear();
        }
    }

    pub fn add_outline(&mut self, scene: SceneId, outline: Outline) {
        if let Some(s) = self.by_id.get_mut(&scene) {
            s.outlines.push(outline);
        }
    }

    pub fn show(&mut self, output: &Output, scene: Option<SceneId>) {
        self.shown.retain(|(o, _)| o != output);
        if let Some(scene) = scene.filter(|s| self.exists(*s)) {
            self.shown.push((output.clone(), scene));
        }
    }

    pub fn on(&self, output: &Output) -> Option<SceneId> {
        let (_, id) = self.shown.iter().find(|(o, _)| o == output)?;
        Some(*id)
    }

    pub fn shown_on(&self, output: &Output) -> Option<&Scene> {
        self.by_id.get(&self.on(output)?)
    }

    pub fn shown_on_mut(&mut self, output: &Output) -> Option<&mut Scene> {
        self.by_id.get_mut(&self.on(output)?)
    }

    pub fn show_nothing(&mut self) {
        self.shown.clear();
    }
}
