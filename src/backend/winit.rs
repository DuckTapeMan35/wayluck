use crate::{
    Wayluck,
    capture::image_capture::{self, DmabufTarget},
    capture::screencopy,
    entities::{
        OutputId,
        outputs::{Modes, set_only_mode},
    },
    render,
};
use smithay::{
    backend::{
        egl::EGLDevice,
        renderer::{ImportDma, damage::OutputDamageTracker, gles::GlesRenderer},
        winit::{self, WinitEvent, WinitGraphicsBackend},
    },
    output::{Mode, Output, PhysicalProperties, Subpixel},
    reexports::calloop::{EventLoop, ping::make_ping},
    utils::{Physical, Size, Transform},
    wayland::dmabuf::DmabufFeedbackBuilder,
};
use std::{cell::RefCell, rc::Rc};

fn refresh_of(backend: &WinitGraphicsBackend<GlesRenderer>) -> i32 {
    backend
        .window()
        .current_monitor()
        .and_then(|m| m.current_video_mode())
        .and_then(|mode| mode.refresh_rate_millihertz())
        .map_or(60_000, |r| r.get() as i32)
}

pub fn init(
    event_loop: &mut EventLoop<Wayluck>,
    state: &mut Wayluck,
) -> Result<(), Box<dyn std::error::Error>> {
    let (backend, winit) = winit::init::<GlesRenderer>()?;
    let backend = Rc::new(RefCell::new(backend));
    let output = spawn_output(state, &backend.borrow());
    dmabuf(state, &backend);

    let (ping, asked) = make_ping()?;
    let b = backend.clone();
    event_loop.handle().insert_source(asked, move |_, _, _| {
        b.borrow().window().request_redraw();
    })?;
    state.redraw = Some(ping);
    state.queue_redraw();

    let mut window = Window {
        backend,
        damage: OutputDamageTracker::from_output(&output),
        changes: OutputDamageTracker::from_output(&output),
        output,
    };
    event_loop
        .handle()
        .insert_source(winit, move |event, _, state| match event {
            WinitEvent::Resized { size, .. } => window.resized(state, size),
            WinitEvent::Redraw => window.redraw(state),
            WinitEvent::CloseRequested => state.loop_signal.stop(),
            WinitEvent::Input(event) => state.handle_input(event),
            WinitEvent::Focus(false) => state.release_all_keys(),
            _ => {}
        })?;
    Ok(())
}

fn spawn_output(state: &mut Wayluck, backend: &WinitGraphicsBackend<GlesRenderer>) -> Output {
    let mode = Mode {
        size: backend.window_size(),
        refresh: refresh_of(backend),
    };
    let output = Output::new(
        "WINIT-1".to_string(),
        PhysicalProperties {
            size: (0, 0).into(),
            subpixel: Subpixel::Unknown,
            make: "wayluck".into(),
            model: "winit".into(),
            serial_number: String::new(),
        },
    );
    // Flipped180: what winit's GL surface needs to come out the right way up.
    OutputId::spawn_monitor(
        state,
        output.clone(),
        vec![mode],
        mode,
        Transform::Flipped180,
    );
    output
}

struct Window {
    backend: Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>,
    output: Output,
    damage: OutputDamageTracker,
    /// What changed since the last frame, for screen sharing.
    changes: OutputDamageTracker,
}

impl Window {
    fn resized(&self, state: &mut Wayluck, size: Size<i32, Physical>) {
        let mode = Mode {
            size,
            refresh: refresh_of(&self.backend.borrow()),
        };
        set_only_mode(&self.output, mode);
        self.output
            .change_current_state(Some(mode), None, None, None);
        if let Some(id) = OutputId::of(&self.output) {
            let (all, preferred) = (vec![mode], mode);
            state.outputs.modes.insert(id, Modes { all, preferred });
        }
        state.monitors_rearranged();
    }

    fn redraw(&mut self, state: &mut Wayluck) {
        let mut backend = self.backend.borrow_mut();
        // 0: unknown, all of it.
        let age = backend.buffer_age().unwrap_or(0);
        let rendered = match backend.bind() {
            Ok((renderer, mut framebuffer)) => render::render_output(
                state,
                &self.output,
                renderer,
                &mut framebuffer,
                &mut self.damage,
                age,
            ),
            Err(e) => return tracing::warn!("binding the window: {e}"),
        };
        match rendered {
            Ok(None) => {} // nothing changed after all
            Ok(Some(damage)) => {
                if let Err(e) = backend.submit(Some(&damage)) {
                    tracing::warn!("showing the frame: {e}");
                }
            }
            Err(e) => tracing::warn!("rendering: {e}"),
        }

        let elements = render::elements(state, &self.output, backend.renderer());
        let changed = matches!(self.changes.damage_output(1, &elements),
            Ok((Some(d), _)) if !d.is_empty());
        screencopy::capture(state, &self.output, backend.renderer(), changed);
        screencopy::capture_virtual(state, backend.renderer());
        image_capture::capture_frames(state, backend.renderer());
        render::frame_done(state, &self.output);
    }
}

fn dmabuf(state: &mut Wayluck, backend: &Rc<RefCell<WinitGraphicsBackend<GlesRenderer>>>) {
    let mut b = backend.borrow_mut();
    let formats = b.renderer().dmabuf_formats();
    let render_node = EGLDevice::device_for_display(b.renderer().egl_context().display())
        .ok()
        .and_then(|device| device.try_get_render_node().ok().flatten());
    let feedback = render_node.and_then(|node| {
        DmabufFeedbackBuilder::new(node.dev_id(), formats.clone())
            .build()
            .ok()
    });
    // Captures may be dmabufs on its GPU too, if it's known.
    let render_formats = b.renderer().egl_context().dmabuf_render_formats();
    state.image_capture.dmabuf =
        render_node.map(|node| DmabufTarget::new(node.dev_id(), render_formats));
    let dh = state.display_handle.clone();
    match feedback {
        Some(feedback) => {
            tracing::info!("linux-dmabuf v4, on {:?}", render_node);
            state
                .dmabuf_state
                .create_global_with_default_feedback::<Wayluck>(&dh, &feedback);
        }
        None => {
            tracing::info!("linux-dmabuf v3 (no render node)");
            state.dmabuf_state.create_global::<Wayluck>(&dh, formats);
        }
    }
    let renderer = backend.clone();
    state.import_dmabuf = Some(Box::new(move |dmabuf| {
        renderer
            .borrow_mut()
            .renderer()
            .import_dmabuf(dmabuf, None)
            .is_ok()
    }));
}
