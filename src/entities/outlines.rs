use crate::{
    Wayluck,
    entities::{OutlineId, SceneId},
    render::rounded,
};
use smithay::{
    backend::renderer::gles::element::PixelShaderElement,
    utils::{Logical, Rectangle},
};
use std::collections::HashMap;

pub enum OutlineChange {
    Place(SceneId, Rectangle<i32, Logical>),
    Hide,
    Line(Line),
    Clip(Rectangle<i32, Logical>),
}

#[derive(Clone, Copy, Default)]
pub struct Line {
    pub width: u32,
    pub color: [f32; 4],
    pub radius: u32,
}

impl OutlineId {
    pub fn spawn(state: &mut Wayluck) -> OutlineId {
        let id = OutlineId::new(&mut state.entities);
        state.outlines.by_id.insert(id, Outline::default());
        id
    }

    pub fn deinit(self, state: &mut Wayluck) {
        state.outlines.take_out(self);
        state.outlines.by_id.remove(&self);
        state.queue_redraw();
    }
}

#[derive(Default)]
pub struct Outline {
    placed: Option<(SceneId, Rectangle<i32, Logical>)>,
    line: Line,
    clip: Option<Rectangle<i32, Logical>>,
    pub drawn: Option<(rounded::Outline, PixelShaderElement)>,
}

impl Outline {
    pub fn to_draw(&self) -> Option<rounded::Outline> {
        let (_, rect) = self.placed?;
        let Line {
            width,
            color,
            radius,
        } = self.line;
        let clip = self.clip.map_or(rect, |mut clip| {
            clip.loc += rect.loc;
            clip
        });
        (width > 0).then_some(rounded::Outline {
            rect,
            clip,
            width,
            color,
            radius,
        })
    }
}

#[derive(Default)]
pub struct Outlines {
    by_id: HashMap<OutlineId, Outline>,
    stack: Vec<OutlineId>,
}

impl Outlines {
    pub fn in_scene(&self, scene: SceneId) -> Vec<OutlineId> {
        let placed_in = |id: &OutlineId| self.by_id[id].placed.is_some_and(|(s, _)| s == scene);
        self.stack.iter().copied().filter(placed_in).collect()
    }

    pub fn get_mut(&mut self, id: OutlineId) -> Option<&mut Outline> {
        self.by_id.get_mut(&id)
    }

    pub fn change(&mut self, id: OutlineId, change: OutlineChange) {
        if let OutlineChange::Place(..) | OutlineChange::Hide = change {
            self.take_out(id);
        }
        let Some(outline) = self.by_id.get_mut(&id) else {
            return;
        };
        match change {
            OutlineChange::Place(scene, rect) => {
                outline.placed = Some((scene, rect));
                self.stack.push(id);
            }
            OutlineChange::Hide => {}
            OutlineChange::Line(line) => outline.line = line,
            OutlineChange::Clip(clip) => outline.clip = Some(clip).filter(|c| !c.is_empty()),
        }
    }

    fn take_out(&mut self, id: OutlineId) {
        self.stack.retain(|o| *o != id);
        if let Some(outline) = self.by_id.get_mut(&id) {
            outline.placed = None;
        }
    }
}
