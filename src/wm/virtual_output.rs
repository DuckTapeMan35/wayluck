use crate::{Wayluck, capture::image_capture, entities::OutputId, render};
use smithay::{
    output::Output,
    reexports::calloop::timer::{TimeoutAction, Timer},
};
use std::time::Duration;

impl Wayluck {
    pub fn virtual_output_gone(&mut self, output: &Output) {
        self.captures.retain(|(o, _)| o != output);
        self.scenes.show(output, None);
        self.space.unmap_output(output);
        self.fail_screencopies(output);
        self.stop_capture_sessions(&image_capture::Source::Output(output.clone()));
        self.sync_space();
    }

    pub fn start_pacing(&mut self, output: &Output) {
        let Some(id) = OutputId::of(output).filter(|id| self.outputs.is_virtual(*id)) else {
            return;
        };
        let refresh = output.current_mode().map_or(0, |m| m.refresh);
        // mHz: 120000 is 120 Hz. None given: 60 Hz.
        let refresh = if refresh > 0 { refresh as u64 } else { 60_000 };
        let every = Duration::from_nanos(1_000_000_000_000 / refresh);
        let paced = output.clone();
        let pacer =
            self.loop_handle
                .insert_source(Timer::from_duration(every), move |_, _, state| {
                    render::frame_done(state, &paced);
                    TimeoutAction::ToDuration(every)
                });
        match pacer {
            Ok(token) => {
                if let Some(v) = self.outputs.virtuals.get_mut(&id) {
                    v.pacer = Some(token);
                }
            }
            Err(e) => tracing::warn!("can't pace {}: {e}", output.name()),
        }
    }

    pub fn stop_pacing(&mut self, output: &Output) {
        let pacer = (OutputId::of(output))
            .and_then(|id| self.outputs.virtuals.get_mut(&id))
            .and_then(|v| v.pacer.take());
        if let Some(token) = pacer {
            self.loop_handle.remove(token);
        }
    }
}
