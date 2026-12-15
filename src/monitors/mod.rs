pub mod management;

use crate::{
    Wayluck,
    capture::image_capture,
    entities::{LayerId, OutputId},
};
use smithay::{
    backend::input::InputTime,
    desktop::layer_map_for_output,
    output::Output,
    utils::{Logical, Point, Size},
};

impl Wayluck {
    pub fn monitor_shown(&mut self, output: &Output) {
        self.outputs.came_or_went.push((output.clone(), true));
    }

    pub fn monitor_hidden(&mut self, output: &Output) {
        self.outputs.came_or_went.push((output.clone(), false));
    }

    pub fn monitors_rearranged(&mut self) {
        self.outputs.rearranged = true;
    }

    pub fn sync_monitors(&mut self) {
        let came_or_went = std::mem::take(&mut self.outputs.came_or_went);
        let rearranged = std::mem::take(&mut self.outputs.rearranged);
        if came_or_went.is_empty() && !rearranged {
            return;
        }
        let went = came_or_went.iter().filter(|(_, came)| !came);
        let went: Vec<Output> = went.map(|(o, _)| o.clone()).collect();
        for output in &went {
            self.clear_monitor(output);
        }
        if rearranged {
            for output in self.monitors().cloned().collect::<Vec<_>>() {
                layer_map_for_output(&output).arrange();
                self.wm_output_changed(&output);
            }
        }
        self.lay_out();
        let shown: Vec<Output> = self.monitors().cloned().collect();
        for (output, came) in &came_or_went {
            if *came && shown.contains(output) {
                self.wm_output_added(output);
            }
        }
        for output in &shown {
            self.usable_changed(output);
        }
        let pointer = self.seat.get_pointer().unwrap().current_location();
        let kept = self.keep_on_monitors(pointer, pointer);
        if kept != pointer {
            self.move_pointer(kept, InputTime::now());
        }

        // Center the cursor once, when the first output appears.
        if !self.cursor_centered {
            let first = self.monitors().next().cloned();
            if let Some(output) = first {
                let geo = self
                    .space
                    .output_geometry(&output)
                    .expect("monitor is in the space");
                let center = Point::from((
                    geo.loc.x as f64 + geo.size.w as f64 / 2.0,
                    geo.loc.y as f64 + geo.size.h as f64 / 2.0,
                ));
                self.move_pointer(center, InputTime::now());
                self.cursor_centered = true;
            }
        }

        if !came_or_went.is_empty() && self.wm.manager.is_none() {
            self.show_own_scene();
        }
        self.sync_space();
        self.workspace_list_changed();
        self.taskbars_changed();
        self.x_work_area_changed();
        self.queue_redraw();
    }

    fn clear_monitor(&mut self, output: &Output) {
        let layers: Vec<_> = layer_map_for_output(output).layers().cloned().collect();
        for layer in layers {
            layer.layer_surface().send_close();
            if let Some(id) = LayerId::of(layer.wl_surface()) {
                id.despawn(self);
            }
        }
        self.scenes.show(output, None);
        self.space.unmap_output(output);
        self.fail_screencopies(output);
        self.stop_capture_sessions(&image_capture::Source::Output(output.clone()));
        self.wm_output_removed(output);
    }

    pub fn enable_monitor(&mut self, id: OutputId, enabled: bool) {
        let Some(output) = self.outputs.get(id).cloned() else {
            return;
        };
        if self.outputs.is_enabled(id) == enabled {
            return;
        }
        if enabled {
            let global = output.create_global::<Wayluck>(&self.display_handle);
            self.outputs.enable(id, global);
            tracing::info!("{}: enabled", output.name());
            self.monitor_shown(&output);
        } else {
            if let Some(global) = self.outputs.disable(id) {
                self.display_handle.remove_global::<Wayluck>(global);
            }
            if let Some(blank) = &self.blank_monitor {
                blank(&output);
            }
            tracing::info!("{}: disabled", output.name());
            self.monitor_hidden(&output);
        }
    }

    /// Monitors put somewhere there, the others side by side right of
    /// them, then virtual outputs.
    pub fn lay_out(&mut self) {
        let outputs = &self.outputs;
        let width = |id: OutputId| outputs.get(id).map_or(0, |o| size(o).w);
        let shown: Vec<OutputId> = (outputs.monitor_ids())
            .filter(|id| outputs.is_enabled(*id))
            .collect();
        let mut x = (shown.iter())
            .filter_map(|id| Some(outputs.placed.get(id)?.x + width(*id)))
            .max()
            .unwrap_or(0);
        let mut places = Vec::new();
        let virtuals: Vec<OutputId> = outputs.virtual_ids().collect();
        for id in shown {
            let at = outputs.placed.get(&id).copied().unwrap_or_else(|| {
                let at = (x, 0).into();
                x += width(id);
                at
            });
            places.push((id, at));
        }
        for id in virtuals {
            places.push((id, (x, 0).into()));
            x += width(id);
        }
        let places: Vec<(Output, Point<i32, Logical>)> = (places.into_iter())
            .filter_map(|(id, at)| Some((outputs.get(id)?.clone(), at)))
            .collect();
        for (output, at) in places {
            if self.space.output_geometry(&output).map(|g| g.loc) != Some(at) {
                output.change_current_state(None, None, None, Some(at));
                self.space.map_output(&output, at);
                self.wm_output_changed(&output);
            }
        }
        self.output_heads_changed();
    }

    /// The monitor at location, if one is there.
    pub fn monitor_at(&self, location: Point<f64, Logical>) -> Option<&Output> {
        self.monitors().find(|o| {
            (self.space.output_geometry(o)).is_some_and(|g| g.to_f64().contains(location))
        })
    }

    /// Where the pointer goes, asked to go to location from from: there, if
    /// that's on a monitor; else as near as it gets on the one it's on.
    pub fn keep_on_monitors(
        &self,
        from: Point<f64, Logical>,
        location: Point<f64, Logical>,
    ) -> Point<f64, Logical> {
        if self.monitor_at(location).is_some() {
            return location;
        }
        let on = self.monitor_at(from).or(self.monitors().next());
        let Some(area) = on.and_then(|o| self.space.output_geometry(o)) else {
            return location;
        };
        let (x0, y0) = (area.loc.x as f64, area.loc.y as f64);
        (
            location.x.clamp(x0, x0 + area.size.w as f64 - 1.0),
            location.y.clamp(y0, y0 + area.size.h as f64 - 1.0),
        )
            .into()
    }
}

/// An output's size, where it's mapped (as smithay's space has it).
pub fn size(output: &Output) -> Size<i32, Logical> {
    let mode = output.current_mode().map_or_else(Size::default, |m| m.size);
    let scale = output.current_scale().fractional_scale();
    let turned = output.current_transform().transform_size(mode);
    turned.to_f64().to_logical(scale).to_i32_ceil()
}
