use crate::{Wayluck, entities::OutputId};
use smithay::{
    backend::renderer::damage::OutputDamageTracker,
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::{calloop::RegistrationToken, wayland_server::backend::GlobalId},
    utils::{Logical, Physical, Point, Size, Transform},
};
use std::collections::HashMap;

pub struct Virtual {
    pub template: Option<Output>,
    pub damage: OutputDamageTracker,
    pub pacer: Option<RegistrationToken>,
}

pub struct Modes {
    pub all: Vec<Mode>,
    pub preferred: Mode,
}

#[derive(Default)]
pub struct Outputs {
    by_id: HashMap<OutputId, Output>,
    order: Vec<OutputId>,
    globals: HashMap<OutputId, GlobalId>,
    pub placed: HashMap<OutputId, Point<i32, Logical>>,
    pub virtuals: HashMap<OutputId, Virtual>,
    pub came_or_went: Vec<(Output, bool)>,
    pub rearranged: bool,
    pub modes: HashMap<OutputId, Modes>,
}

impl Outputs {
    fn insert(&mut self, id: OutputId, output: Output, global: GlobalId) {
        output.user_data().insert_if_missing(|| id);
        self.by_id.insert(id, output);
        self.order.push(id);
        self.globals.insert(id, global);
    }

    fn remove(&mut self, id: OutputId) -> Option<Output> {
        self.order.retain(|o| *o != id);
        self.globals.remove(&id);
        self.placed.remove(&id);
        self.virtuals.remove(&id);
        self.modes.remove(&id);
        self.by_id.remove(&id)
    }

    pub fn enable(&mut self, id: OutputId, global: GlobalId) {
        self.globals.insert(id, global);
    }

    pub fn disable(&mut self, id: OutputId) -> Option<GlobalId> {
        self.globals.remove(&id)
    }

    pub fn get(&self, id: OutputId) -> Option<&Output> {
        self.by_id.get(&id)
    }

    pub fn is_virtual(&self, id: OutputId) -> bool {
        self.virtuals.contains_key(&id)
    }

    pub fn is_enabled(&self, id: OutputId) -> bool {
        self.globals.contains_key(&id)
    }

    /// Enabled or not, left to right.
    pub fn monitor_ids(&self) -> impl Iterator<Item = OutputId> + '_ {
        self.order
            .iter()
            .copied()
            .filter(|id| !self.is_virtual(*id))
    }

    pub fn virtual_ids(&self) -> impl Iterator<Item = OutputId> + '_ {
        self.order.iter().copied().filter(|id| self.is_virtual(*id))
    }
}

impl OutputId {
    pub fn spawn_monitor(
        state: &mut Wayluck,
        output: Output,
        modes: Vec<Mode>,
        mode: Mode,
        transform: Transform,
    ) -> OutputId {
        set_only_mode(&output, mode);
        output.change_current_state(Some(mode), Some(transform), None, None);
        let id = OutputId::new_output(state, &output);
        let mut all = Vec::new();
        for m in modes.into_iter().chain([mode]) {
            if !all.contains(&m) {
                all.push(m);
            }
        }
        let preferred = mode;
        state.outputs.modes.insert(id, Modes { all, preferred });
        tracing::info!(
            "{}: {}x{} at {} mHz",
            output.name(),
            mode.size.w,
            mode.size.h,
            mode.refresh
        );
        state.monitor_shown(&output);
        id
    }

    /// Paced at refresh mHz, unless it has a template.
    pub fn spawn_virtual(
        state: &mut Wayluck,
        size: Size<i32, Physical>,
        template: Option<Output>,
        refresh: i32,
    ) -> (OutputId, Output) {
        state.virtual_count += 1;
        let output = Output::new(
            format!("VIRTUAL-{}", state.virtual_count),
            PhysicalProperties {
                size: (0, 0).into(),
                subpixel: Subpixel::Unknown,
                make: "wayluck".into(),
                model: "virtual".into(),
                serial_number: String::new(),
            },
        );
        let refresh = (template.as_ref())
            .and_then(Output::current_mode)
            .map_or(refresh, |m| m.refresh);
        let mode = Mode { size, refresh };
        // Right of every other output: the pointer, kept on monitors, never gets there.
        let x = (state.space.outputs())
            .filter_map(|o| state.space.output_geometry(o))
            .map(|g| g.loc.x + g.size.w)
            .max()
            .unwrap_or(0);
        output.change_current_state(
            Some(mode),
            Some(Transform::Normal),
            None,
            Some((x, 0).into()),
        );
        output.set_preferred(mode);
        let id = OutputId::new_output(state, &output);
        let virtual_output = Virtual {
            damage: OutputDamageTracker::from_output(&output),
            template,
            pacer: None,
        };
        state.outputs.virtuals.insert(id, virtual_output);
        state.space.map_output(&output, (x, 0));
        tracing::info!("{}: {}x{}, virtual", output.name(), size.w, size.h);
        (id, output)
    }

    pub fn of(output: &Output) -> Option<OutputId> {
        output.user_data().get::<OutputId>().copied()
    }

    pub fn new_output(state: &mut Wayluck, output: &Output) -> OutputId {
        let id = OutputId::new(&mut state.entities);
        let global = output.create_global::<Wayluck>(&state.display_handle);
        state.outputs.insert(id, output.clone(), global);
        id
    }

    /// Only through despawn.
    pub fn deinit(self, state: &mut Wayluck) {
        let Some(output) = state.outputs.get(self).cloned() else {
            return;
        };
        let is_virtual = state.outputs.is_virtual(self);
        if is_virtual {
            state.stop_pacing(&output);
        }
        let global = state.outputs.globals.remove(&self);
        let shown = global.is_some();
        if let Some(global) = global {
            state.display_handle.remove_global::<Wayluck>(global);
        }
        state.outputs.remove(self);
        match (is_virtual, shown) {
            (true, _) => state.virtual_output_gone(&output),
            (false, true) => state.monitor_hidden(&output),
            (false, false) => state.output_heads_changed(),
        }
        tracing::info!("{}: gone", output.name());
    }
}

pub fn set_only_mode(output: &Output, mode: Mode) {
    // Clients hear of no other: some take the last they hear of for this one.
    for other in output.modes().into_iter().filter(|m| *m != mode) {
        output.delete_mode(other);
    }
    output.set_preferred(mode);
}

impl Wayluck {
    pub fn monitors(&self) -> impl Iterator<Item = &Output> {
        (self.outputs.monitor_ids())
            .filter(|id| self.outputs.is_enabled(*id))
            .filter_map(|id| self.outputs.get(id))
    }

    pub fn is_virtual(&self, output: &Output) -> bool {
        OutputId::of(output).is_some_and(|id| self.outputs.is_virtual(id))
    }

    pub fn layers_from(&self, output: &Output) -> Option<Output> {
        let virtual_output = OutputId::of(output).and_then(|id| self.outputs.virtuals.get(&id));
        match virtual_output {
            Some(v) => v.template.clone(),
            None => Some(output.clone()),
        }
    }
}
