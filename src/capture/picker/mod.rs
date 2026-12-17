mod choosing;
pub mod overlay;
mod pick;

use crate::{
    Wayluck,
    capture::guard::Granted,
    entities::{OutputId, SceneId},
    render::text::Text,
    wm::protocol::wayluck_wm_scene_v1::WayluckWmSceneV1,
};
pub use pick::run_pick;
use smithay::{
    output::Output,
    reexports::{
        calloop::{
            Interest, LoopHandle, Mode, PostAction, RegistrationToken,
            generic::Generic,
            timer::{TimeoutAction, Timer},
        },
        wayland_server::Resource,
    },
};
use std::{
    ffi::{OsStr, OsString},
    io::{ErrorKind, Read, Write},
    os::unix::net::{UnixListener, UnixStream},
    path::{Path, PathBuf},
    time::Duration,
};

/// How long a picker waits for the window manager's workspaces, at most.
const OFFERS_PATIENCE: Duration = Duration::from_millis(200);

/// How long a virtual output made for a shared workspace waits to be
/// captured: if nothing has by then, it's as if capture stopped.
const SHARE_PATIENCE: Duration = Duration::from_secs(10);

#[derive(Default)]
pub struct Picking {
    askers: Vec<Asker>,
    next_asker: u64,
    open: bool,
    timer: Option<RegistrationToken>,
    offers: Vec<Offer>,
    shown: Option<overlay::Shown>,
    text: Option<Option<Text>>,
    buttons: Vec<u32>,
}

struct Asker {
    number: u64,
    connection: UnixStream,
    watch: RegistrationToken,
}

pub fn pick_socket(runtime_dir: &Path, wayland_display: &OsStr) -> PathBuf {
    let mut name = OsString::from("wayluck-pick.");
    name.push(wayland_display);
    runtime_dir.join(name)
}

struct Offer {
    scene: SceneId,
    wm_scene: WayluckWmSceneV1,
    output: Output,
    name: String,
}

impl Wayluck {
    pub fn listen_for_picks(handle: &LoopHandle<'static, Wayluck>, wayland_display: &OsStr) {
        let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
            return tracing::warn!("no pick socket: XDG_RUNTIME_DIR isn't set");
        };
        let path = pick_socket(Path::new(&dir), wayland_display);
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).and_then(|l| {
            l.set_nonblocking(true)?;
            Ok(l)
        });
        let listener = match listener {
            Ok(listener) => listener,
            Err(e) => return tracing::warn!("no pick socket at {}: {e}", path.display()),
        };
        let source = Generic::new(listener, Interest::READ, Mode::Level);
        let added = handle.insert_source(source, |_, listener, state| {
            while let Ok((connection, _)) = listener.accept() {
                state.pick(connection);
            }
            Ok(PostAction::Continue)
        });
        if let Err(e) = added {
            tracing::warn!("no pick socket: {e}");
        }
    }

    fn pick(&mut self, connection: UnixStream) {
        let number = self.picking.next_asker;
        self.picking.next_asker += 1;
        let Some(watch) = self.watch_asker(&connection, number) else {
            return tracing::warn!("pick {number}: can't watch the connection: not asked");
        };
        self.picking.askers.push(Asker {
            number,
            connection,
            watch,
        });
        if self.picking.open {
            return tracing::info!("pick {number}: asked while the picker is open: waits for it");
        }
        tracing::info!("pick {number}: asked what to share");
        self.picking.open = true;
        self.picking.offers.clear();
        let Some(manager) = self.wm.manager.clone() else {
            return self.show_picker();
        };
        manager.picker_opened();
        let timer = Timer::from_duration(OFFERS_PATIENCE);
        let timer = self.loop_handle.insert_source(timer, |_, _, state| {
            state.picking.timer = None;
            state.show_picker();
            TimeoutAction::Drop
        });
        self.picking.timer = timer.ok();
    }

    pub fn clear_offers(&mut self) {
        self.picking.offers.clear();
    }

    pub fn offer_workspace(&mut self, wm_scene: WayluckWmSceneV1, output: Output, name: String) {
        let Some(&scene) = wm_scene.data::<SceneId>() else {
            return;
        };
        self.picking.offers.retain(|o| o.scene != scene);
        self.picking.offers.push(Offer {
            scene,
            wm_scene,
            output,
            name,
        });
    }

    fn share_workspace(&mut self, number: u32) {
        let offer = (self.picking.offers.iter()).find(|o| u32::from(o.scene) == number);
        let Some(offer) = offer else {
            return self.answer(None);
        };
        let (scene, wm_scene, template) =
            (offer.scene, offer.wm_scene.clone(), offer.output.clone());
        let Some(mode) = template.current_mode() else {
            return self.answer(None);
        };
        let (id, output) = OutputId::spawn_virtual(self, mode.size, Some(template), 0);
        self.scenes.show(&output, Some(scene));
        self.sync_space();
        if !self.wm_share_workspace(&output, &wm_scene) {
            id.despawn(self);
            return self.answer(None);
        }
        // Nothing captures it after all (the app gave up): it goes.
        let unclaimed = output.clone();
        let timer = Timer::from_duration(SHARE_PATIENCE);
        let timer = self.loop_handle.insert_source(timer, move |_, _, state| {
            let captured = state.captures.iter().any(|(o, _)| *o == unclaimed);
            if state.is_virtual(&unclaimed) && !captured {
                state.wm_capture(&unclaimed, false);
            }
            TimeoutAction::Drop
        });
        if let Err(e) = timer {
            tracing::warn!("can't watch a shared workspace's output: {e}");
        }
        self.grant_capture(Granted::Output(output.clone()));
        self.answer(Some(format!("Monitor: {}", output.name())));
    }

    /// The window manager offered all it will (or took too long): the
    /// picker goes up.
    pub fn offers_done(&mut self) {
        let Some(timer) = self.picking.timer.take() else {
            return; // not waiting for offers
        };
        self.loop_handle.remove(timer);
        self.show_picker();
    }

    /// Whoever asked going (hanging up) stops waiting; the last one going
    /// closes the picker.
    fn watch_asker(&mut self, connection: &UnixStream, number: u64) -> Option<RegistrationToken> {
        let watched = connection.try_clone().and_then(|c| {
            c.set_nonblocking(true)?;
            Ok(c)
        });
        let source = Generic::new(watched.ok()?, Interest::READ, Mode::Level);
        let watch = self
            .loop_handle
            .insert_source(source, move |_, connection, state| {
                // They say nothing: anything to read is their end closing.
                match (&**connection).read(&mut [0; 64]) {
                    Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(PostAction::Continue),
                    Ok(n) if n > 0 => Ok(PostAction::Continue),
                    _ => {
                        tracing::info!("pick {number}: went before the answer");
                        state.picking.askers.retain(|a| a.number != number);
                        if state.picking.askers.is_empty() {
                            state.picker_gone();
                        }
                        Ok(PostAction::Remove)
                    }
                }
            });
        watch.ok()
    }

    /// The picker answers: whoever asked hears (Some: chosen, None:
    /// cancelled, the connection closed with nothing said), if they're
    /// still there.
    fn answer(&mut self, answer: Option<String>) {
        for mut asker in std::mem::take(&mut self.picking.askers) {
            self.loop_handle.remove(asker.watch);
            let number = asker.number;
            let Some(answer) = &answer else {
                tracing::info!("pick {number}: nothing shared");
                continue;
            };
            match writeln!(asker.connection, "{answer}") {
                Ok(()) => tracing::info!("pick {number}: shared {answer}"),
                Err(e) => tracing::info!("pick {number}: went before the answer ({e})"),
            }
        }
    }

    /// The picker is gone: whoever asked hears it was cancelled (unless it
    /// answered), and the window manager that it closed.
    pub fn picker_gone(&mut self) {
        self.answer(None);
        if self.picking.shown.take().is_some() {
            self.queue_redraw();
            // The client under the pointer has it again.
            self.repoint();
        }
        if let Some(timer) = self.picking.timer.take() {
            self.loop_handle.remove(timer);
        }
        if std::mem::take(&mut self.picking.open) {
            self.picking.offers.clear();
            if let Some(manager) = &self.wm.manager {
                manager.picker_closed();
            }
        }
    }
}
