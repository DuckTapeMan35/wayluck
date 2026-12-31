use crate::{
    Wayluck,
    entities::{OutlineId, SceneId},
    render::rounded,
    windows::animation::{Animation, Motion, Setting},
};
use smithay::{
    backend::renderer::gles::element::PixelShaderElement,
    utils::{Logical, Rectangle},
};
use std::{collections::HashMap, time::Instant};

pub enum OutlineChange {
    Place(SceneId, Rectangle<i32, Logical>),
    Hide,
    LeaveTo(Rectangle<i32, Logical>),
    Instant,
    StartFrom(Rectangle<i32, Logical>),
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
    leaving: bool,
    animation: Option<Animation>,
    line: Line,
    clip: Option<Rectangle<i32, Logical>>,
    pub drawn: Option<(rounded::Outline, PixelShaderElement)>,
}

impl Outline {
    fn drawn_at(&self, now: Instant) -> Option<Rectangle<i32, Logical>> {
        let (_, rect) = self.placed?;
        let moving = self.animation.as_ref().and_then(|a| a.at(now));
        moving.or((!self.leaving).then_some(rect))
    }

    fn animate(
        &mut self,
        from: Option<Rectangle<i32, Logical>>,
        to: Rectangle<i32, Logical>,
        setting: Option<Setting>,
        speed: [f64; 4],
        now: Instant,
    ) {
        self.animation = match (from, setting) {
            (Some(from), Some(setting)) if from != to => Some(Animation {
                from,
                to,
                start: now,
                motion: Motion::new(setting, speed),
                ids: Default::default(),
            }),
            _ => None,
        };
    }

    fn speed(&self, now: Instant) -> [f64; 4] {
        (self.animation.as_ref()).map_or([0.0; 4], |a| a.speed(now))
    }

    pub fn to_draw(&self, now: Instant) -> Option<rounded::Outline> {
        let rect = self.drawn_at(now)?;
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

    pub fn place(
        &mut self,
        id: OutlineId,
        scene: SceneId,
        rect: Rectangle<i32, Logical>,
        start: Option<Rectangle<i32, Logical>>,
        setting: Option<Setting>,
        now: Instant,
    ) {
        let Some(outline) = self.by_id.get_mut(&id) else {
            return;
        };
        self.stack.retain(|o| *o != id);
        self.stack.push(id);
        let same_scene = outline.placed.is_some_and(|(s, _)| s == scene);
        let drawn = outline.drawn_at(now).filter(|_| same_scene);
        let start = start.filter(|_| !outline.leaving || drawn.is_none());
        let going = same_scene
            && !outline.leaving
            && start.is_none()
            && setting.is_some()
            && (outline.animation.as_ref()).is_some_and(|a| a.to == rect && a.at(now).is_some());
        if !going {
            let speed = if start.is_none() {
                outline.speed(now)
            } else {
                [0.0; 4]
            };
            outline.animate(start.or(drawn), rect, setting, speed, now);
        }
        outline.placed = Some((scene, rect));
        outline.leaving = false;
    }

    pub fn leave_to(
        &mut self,
        id: OutlineId,
        to: Rectangle<i32, Logical>,
        setting: Option<Setting>,
        now: Instant,
    ) {
        let Some(outline) = self.by_id.get_mut(&id) else {
            return;
        };
        let speed = outline.speed(now);
        outline.animate(outline.drawn_at(now), to, setting, speed, now);
        if outline.animation.is_none() {
            return self.take_out(id);
        }
        outline.leaving = true;
    }

    pub fn change(&mut self, id: OutlineId, change: OutlineChange) {
        let Some(outline) = self.by_id.get_mut(&id) else {
            return;
        };
        match change {
            OutlineChange::Line(line) => outline.line = line,
            OutlineChange::Clip(clip) => outline.clip = Some(clip).filter(|c| !c.is_empty()),
            // Shown first.
            OutlineChange::Place(..)
            | OutlineChange::Hide
            | OutlineChange::LeaveTo(_)
            | OutlineChange::Instant
            | OutlineChange::StartFrom(_) => {}
        }
    }

    pub fn animations_going(&mut self, now: Instant) -> bool {
        let mut any = false;
        let mut gone = Vec::new();
        for (id, outline) in &mut self.by_id {
            let Some(animation) = &outline.animation else {
                continue;
            };
            any = true;
            if animation.at(now).is_none() {
                outline.animation = None;
                if outline.leaving {
                    gone.push(*id);
                }
            }
        }
        for id in gone {
            self.take_out(id);
        }
        any
    }

    pub fn take_out(&mut self, id: OutlineId) {
        self.stack.retain(|o| *o != id);
        if let Some(outline) = self.by_id.get_mut(&id) {
            outline.placed = None;
            outline.leaving = false;
            outline.animation = None;
        }
    }
}
