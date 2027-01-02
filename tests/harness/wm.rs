use super::{Session, wait_for};
use std::{
    os::unix::net::UnixStream,
    sync::{Arc, Mutex},
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry::WlRegistry,
};

/// Client code made from wayluck's window manager protocol.
mod protocol {
    #![allow(
        dead_code,
        non_camel_case_types,
        non_upper_case_globals,
        unused_imports
    )]
    #![allow(clippy::all)]

    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("protocol/wayluck-wm-unstable-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("protocol/wayluck-wm-unstable-v1.xml");
}
use protocol::{
    wayluck_wm_effects_v1::{self, WayluckWmEffectsV1},
    wayluck_wm_layer_v1::{self, WayluckWmLayerV1},
    wayluck_wm_manager_v1::{self, WayluckWmManagerV1},
    wayluck_wm_outline_v1::{self, WayluckWmOutlineV1},
    wayluck_wm_output_v1::{self, WayluckWmOutputV1},
    wayluck_wm_scene_v1::{self, WayluckWmSceneV1},
    wayluck_wm_seat_v1::{self, WayluckWmSeatV1},
    wayluck_wm_transaction_v1::{self, WayluckWmTransactionV1},
    wayluck_wm_window_v1::{self, WayluckWmWindowV1},
    wayluck_wm_workspace_v1::{self, WayluckWmWorkspaceV1},
};

pub type Outline = WayluckWmOutlineV1;
pub type Transaction = WayluckWmTransactionV1;
pub type Placing = (u32, (i32, i32, i32, i32), bool);

type Build = Box<dyn FnOnce(&WayluckWmTransactionV1) + Send>;

type Workspaces = Arc<Mutex<Vec<(String, WayluckWmWorkspaceV1)>>>;

pub const PLACE: (i32, i32, i32, i32) = (100, 100, 400, 300);

#[derive(Clone, Debug, Default)]
pub struct Heard {
    pub id: u32,
    pub title: String,
    pub app_id: String,
    pub workspace_requests: Vec<Option<String>>,
    pub parent: Option<u32>,
    pub size_hints: Option<[i32; 4]>,
    pub fullscreen_requests: Vec<bool>,
    pub kind: Option<u32>,
    pub hints: Option<u32>,
    pub attention: Option<bool>,
    pub activate_requests: usize,
    pub dones: usize,
    pub at_first_done: Option<Box<Heard>>,
    pub closed: bool,
    pub fullscreen_on: Option<String>,
    pub hovered: bool,
}

#[derive(Clone, Debug, Default)]
pub struct HeardOutput {
    pub name: String,
    pub geometry: Option<(i32, i32, i32, i32)>,
    pub removed: bool,
    object: u32,
    proxy: Option<WayluckWmOutputV1>,
}

#[derive(Clone, Debug, Default)]
pub struct HeardLayer {
    pub namespace: String,
    pub layer: Option<u32>,
    pub on_output: bool,
    pub dones: usize,
    pub closed: bool,
}

#[derive(Default)]
struct Log {
    ready: bool,
    seat: Option<WayluckWmSeatV1>,
    effects: Option<WayluckWmEffectsV1>,
    windows: Vec<Heard>,
    unplaced: bool,
    applied: usize,
    failed: usize,
    shared: usize,
    usable: Option<(i32, i32, i32, i32)>,
    layers: Vec<HeardLayer>,
    outputs: Vec<HeardOutput>,
    workspaces_asked: Vec<String>,
    unanswered: u32,
    later: Vec<Build>,
}

pub struct Wm {
    conn: Connection,
    qh: QueueHandle<Client>,
    log: Arc<Mutex<Log>>,
    windows: Arc<Mutex<Vec<(WayluckWmWindowV1, u32)>>>,
    manager: WayluckWmManagerV1,
    layers: Arc<Mutex<Vec<WayluckWmLayerV1>>>,
    workspaces: Workspaces,
    scene: WayluckWmSceneV1,
}

impl Wm {
    pub fn start(session: &Session) -> Wm {
        let stream = UnixStream::connect(session.dir().join(&session.wayland_display)).unwrap();
        let conn = Connection::from_socket(stream).unwrap();
        let (globals, mut queue) = registry_queue_init::<Client>(&conn).unwrap();
        let qh = queue.handle();
        let manager: WayluckWmManagerV1 = globals.bind(&qh, 1..=1, ()).unwrap();
        let log = Arc::new(Mutex::new(Log::default()));
        let windows = Arc::new(Mutex::new(Vec::new()));
        let scene = manager.scene(&qh, ());
        let layers = Arc::new(Mutex::default());
        let workspaces = Workspaces::default();
        let mut client = Client {
            manager: manager.clone(),
            output: None,
            log: log.clone(),
            windows: windows.clone(),
            scene: scene.clone(),
            layers: layers.clone(),
            workspaces: workspaces.clone(),
        };
        std::thread::spawn(move || {
            // Until wayluck goes, at the end of the test.
            while queue.blocking_dispatch(&mut client).is_ok() {}
        });
        let wm = Wm {
            conn,
            qh,
            log,
            windows,
            manager,
            scene,
            layers,
            workspaces,
        };
        wait_for(
            || wm.log.lock().unwrap().ready.then_some(()),
            "the window manager to be told everything",
        );
        wm
    }

    pub fn window(&self, title: &str) -> Heard {
        wait_for(
            || {
                let log = self.log.lock().unwrap();
                log.windows.iter().find(|w| w.title == title).cloned()
            },
            &format!("the window manager to hear of {title}"),
        )
    }

    pub fn wait_for(&self, id: u32, what: &str, f: impl Fn(&Heard) -> bool) -> Heard {
        wait_for(
            || {
                let log = self.log.lock().unwrap();
                log.windows.iter().find(|w| w.id == id && f(w)).cloned()
            },
            what,
        )
    }

    fn send(&self, build: impl FnOnce(&WayluckWmTransactionV1)) {
        let mut log = wait_for(
            || {
                let log = self.log.lock().unwrap();
                (log.unanswered == 0).then_some(log)
            },
            "the last transaction to be answered",
        );
        commit(&mut log, &self.manager, &self.qh, build);
        drop(log);
        self.conn.flush().unwrap();
    }

    pub fn titles(&self) -> Vec<String> {
        let log = self.log.lock().unwrap();
        log.windows.iter().map(|w| w.title.clone()).collect()
    }

    pub fn applied(&self) -> usize {
        self.log.lock().unwrap().applied
    }

    pub fn failed(&self) -> usize {
        self.log.lock().unwrap().failed
    }

    pub fn usable(&self) -> Option<(i32, i32, i32, i32)> {
        self.log.lock().unwrap().usable
    }

    pub fn output(&self, name: &str) -> HeardOutput {
        wait_for(
            || {
                let log = self.log.lock().unwrap();
                // The last of that name: one that came back is another.
                (log.outputs.iter().rev())
                    .find(|o| o.name == name && o.geometry.is_some())
                    .cloned()
            },
            &format!("the output {name}"),
        )
    }

    pub fn layer(&self, namespace: &str) -> HeardLayer {
        wait_for(
            || {
                let log = self.log.lock().unwrap();
                let found = log
                    .layers
                    .iter()
                    .find(|l| l.namespace == namespace && l.dones > 0);
                found.cloned()
            },
            &format!("the layer surface {namespace:?}"),
        )
    }

    pub fn wait_for_layer(&self, namespace: &str, what: &str, f: impl Fn(&HeardLayer) -> bool) {
        wait_for(
            || {
                let log = self.log.lock().unwrap();
                (log.layers.iter())
                    .any(|l| l.namespace == namespace && f(l))
                    .then_some(())
            },
            what,
        );
    }

    pub fn shared(&self) -> usize {
        self.log.lock().unwrap().shared
    }

    pub fn close(&self, id: u32) {
        let window = self.proxy(id);
        self.send(|tx| window.close(tx));
    }

    fn seat(&self) -> WayluckWmSeatV1 {
        self.log
            .lock()
            .unwrap()
            .seat
            .clone()
            .expect("no seat announced")
    }

    fn effects(&self) -> WayluckWmEffectsV1 {
        let effects = self.log.lock().unwrap().effects.clone();
        effects.expect("no effects announced")
    }

    pub fn stop_placing(&self) {
        self.log.lock().unwrap().unplaced = true;
    }

    pub fn set_curve(&self, duration: u32, curve: &[f32]) {
        let effects = self.effects();
        self.send(|tx| effects.curve(tx, duration, floats(curve)));
    }

    pub fn set_spring(&self, stiffness: f64, damping: f64) {
        let effects = self.effects();
        self.send(|tx| effects.spring(tx, stiffness, damping));
    }

    pub fn set_window_curve(&self, id: u32, curve: Option<(u32, &[f32])>) {
        let window = self.proxy(id);
        self.send(|tx| match curve {
            Some((duration, curve)) => window.curve(tx, duration, floats(curve)),
            None => window.default_animation(tx),
        });
    }

    pub fn workspaces_asked(&self) -> Vec<String> {
        self.log.lock().unwrap().workspaces_asked.clone()
    }

    pub fn layer_corners(&self, namespace: &str, radius: u32) {
        let layer = self.layer_proxy(namespace);
        self.send(|tx| {
            layer.corners(tx, radius);
        });
    }

    pub fn layer_shadow(
        &self,
        namespace: &str,
        blur: u32,
        spread: i32,
        (x, y): (i32, i32),
        color: u32,
    ) {
        let layer = self.layer_proxy(namespace);
        self.send(|tx| {
            layer.shadow(tx, blur, spread, x, y, color);
        });
    }

    fn layer_proxy(&self, namespace: &str) -> WayluckWmLayerV1 {
        let log = self.log.lock().unwrap();
        let at = (log.layers.iter())
            .position(|l| l.namespace == namespace && !l.closed)
            .expect("no such layer surface");
        self.layers.lock().unwrap()[at].clone()
    }

    pub fn layer_blur(&self, namespace: &str, mode: u32) {
        let layer = self.layer_proxy(namespace);
        self.send(|tx| {
            layer.blur(tx, mode.try_into().unwrap());
        });
    }

    pub fn place(
        &self,
        id: u32,
        rect: (i32, i32, i32, i32),
        instant: bool,
        start_from: Option<(i32, i32, i32, i32)>,
    ) {
        let (x, y, w, h) = rect;
        let window = self.proxy(id);
        self.send(|tx| {
            window.place(tx, &self.scene, x, y, w, h);
            if instant {
                window.instant(tx);
            }
            if let Some((x, y, w, h)) = start_from {
                window.start_from(tx, x, y, w, h);
            }
        });
    }

    pub fn place_together(&self, windows: &[Placing], all_instant: bool) {
        self.send(|tx| {
            for &(id, (x, y, w, h), instant) in windows {
                let window = self.proxy(id);
                window.place(tx, &self.scene, x, y, w, h);
                if instant {
                    window.instant(tx);
                }
            }
            if all_instant {
                tx.instant();
            }
        });
    }

    pub fn scene(&self) -> &WayluckWmSceneV1 {
        &self.scene
    }

    pub fn outline(&self) -> WayluckWmOutlineV1 {
        self.manager.outline(&self.qh, ())
    }

    pub fn place_outline(&self, outline: &WayluckWmOutlineV1, (x, y, w, h): (i32, i32, i32, i32)) {
        self.send(|tx| outline.place(tx, &self.scene, x, y, w, h));
    }

    pub fn change_outline(&self, change: impl FnOnce(&WayluckWmTransactionV1)) {
        self.send(change);
    }

    pub fn flush(&self) {
        self.conn.flush().unwrap();
    }

    pub fn leave_to(&self, id: u32, (x, y, w, h): (i32, i32, i32, i32), above: bool) {
        self.send(|tx| self.proxy(id).leave_to(tx, x, y, w, h, above.into()));
    }

    pub fn start_from_unplaced(&self, id: u32) {
        self.send(|tx| {
            self.proxy(id).start_from(tx, 0, 0, 10, 10);
        });
    }

    pub fn show_nothing_on(&self, output: &str) {
        let output = self.output(output).proxy.unwrap();
        self.send(|tx| output.show(tx, None));
    }

    pub fn fullscreen(&self, id: u32, on: bool) {
        self.send(|tx| {
            self.proxy(id).fullscreen(tx, on.into());
        });
    }

    pub fn shadow(&self, id: u32, blur: u32, spread: i32, (x, y): (i32, i32), color: u32) {
        self.send(|tx| {
            self.proxy(id).shadow(tx, blur, spread, x, y, color);
        });
    }

    pub fn focus(&self, id: u32) {
        let seat = self.seat();
        self.send(|tx| {
            seat.focus(tx, Some(&self.proxy(id)));
        });
    }

    pub fn focus_without_waiting(&self, id: u32) {
        let (window, seat) = (self.proxy(id), self.seat());
        self.send_now(|tx| seat.focus(tx, Some(&window)));
    }

    pub fn border_without_waiting(&self, id: u32, width: u32, color: u32) {
        let window = self.proxy(id);
        self.send_now(|tx| window.border(tx, width, color, color, color, color, 0));
    }

    fn send_now(&self, build: impl FnOnce(&WayluckWmTransactionV1)) {
        commit(
            &mut self.log.lock().unwrap(),
            &self.manager,
            &self.qh,
            build,
        );
        self.conn.flush().unwrap();
    }

    pub fn blur(&self, id: u32, mode: u32) {
        self.send(|tx| {
            self.proxy(id).blur(tx, mode.try_into().unwrap());
        });
    }

    pub fn set_blur(&self, passes: u32, offset: f64) {
        let effects = self.effects();
        self.send(|tx| effects.blur(tx, passes, offset));
    }

    pub fn border(&self, id: u32, width: u32, color: u32) {
        self.send(|tx| {
            self.proxy(id)
                .border(tx, width, color, color, color, color, 0);
        });
    }

    pub fn quit(self) {
        self.manager.destroy();
        self.conn.flush().unwrap();
    }

    pub fn virtual_output(&self, width: i32, height: i32) {
        let _kept = self
            .manager
            .virtual_output(width, height, None, 60_000, &self.qh, ());
        self.conn.flush().unwrap();
    }

    pub fn set_name(&self, name: &str) {
        self.send(|tx| self.manager.name(tx, name.into()));
    }

    pub fn add_workspace(&self, name: &str) {
        let workspace = self.manager.workspace(&self.qh, ());
        self.send(|tx| {
            workspace.name(tx, name.into());
        });
        self.workspaces
            .lock()
            .unwrap()
            .push((name.into(), workspace));
    }

    pub fn activate_workspace(&self, name: &str) {
        for (n, workspace) in self.workspaces.lock().unwrap().iter() {
            self.send(|tx| {
                let state = if n == name {
                    wayluck_wm_workspace_v1::State::Active
                } else {
                    wayluck_wm_workspace_v1::State::empty()
                };
                workspace.state(tx, state);
            });
        }
    }

    pub fn workspace_on(&self, name: &str, output: &str, active: bool) {
        let output = self.output(output).proxy.unwrap();
        let workspaces = self.workspaces.lock().unwrap();
        let found = workspaces.iter().find(|(n, _)| n == name);
        let workspace = found.unwrap().1.clone();
        self.send(move |tx| {
            workspace.output(tx, Some(&output));
            let state = match active {
                true => wayluck_wm_workspace_v1::State::Active,
                false => wayluck_wm_workspace_v1::State::empty(),
            };
            workspace.state(tx, state);
        });
    }

    pub fn remove_workspace(&self, name: &str) {
        let mut workspaces = self.workspaces.lock().unwrap();
        let at = workspaces.iter().position(|(n, _)| n == name).unwrap();
        workspaces.remove(at).1.destroy();
        self.conn.flush().unwrap();
    }

    pub fn window_workspace(&self, id: u32, name: Option<&str>) {
        let workspaces = self.workspaces.lock().unwrap();
        let workspace = name.map(|name| {
            let found = workspaces.iter().find(|(n, _)| n == name);
            found.unwrap().1.clone()
        });
        self.send(|tx| {
            self.proxy(id).workspace(tx, workspace.as_ref());
        });
    }

    fn proxy(&self, id: u32) -> WayluckWmWindowV1 {
        let windows = self.windows.lock().unwrap();
        let (proxy, _) = windows
            .iter()
            .find(|(_, i)| *i == id)
            .expect("no such window");
        proxy.clone()
    }
}

fn floats(curve: &[f32]) -> Vec<u8> {
    curve.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

struct Client {
    manager: WayluckWmManagerV1,
    scene: WayluckWmSceneV1,
    output: Option<WayluckWmOutputV1>,
    log: Arc<Mutex<Log>>,
    windows: Arc<Mutex<Vec<(WayluckWmWindowV1, u32)>>>,
    layers: Arc<Mutex<Vec<WayluckWmLayerV1>>>,
    workspaces: Workspaces,
}

fn commit(
    log: &mut Log,
    manager: &WayluckWmManagerV1,
    qh: &QueueHandle<Client>,
    build: impl FnOnce(&WayluckWmTransactionV1),
) {
    let tx = manager.transaction(qh, ());
    build(&tx);
    tx.commit();
    log.unanswered += 1;
}

impl Client {
    fn heard(&self, proxy: &WayluckWmWindowV1, f: impl FnOnce(&mut Heard)) {
        let Some(id) = self.id_of(proxy) else {
            return;
        };
        let mut log = self.log.lock().unwrap();
        if let Some(heard) = log.windows.iter_mut().find(|w| w.id == id) {
            f(heard);
        }
    }

    fn send(
        &self,
        qh: &QueueHandle<Client>,
        build: impl FnOnce(&WayluckWmTransactionV1) + Send + 'static,
    ) {
        let mut log = self.log.lock().unwrap();
        if log.unanswered > 0 {
            log.later.push(Box::new(build));
        } else {
            commit(&mut log, &self.manager, qh, build);
        }
    }

    fn id_of(&self, proxy: &WayluckWmWindowV1) -> Option<u32> {
        let windows = self.windows.lock().unwrap();
        windows.iter().find(|(p, _)| p == proxy).map(|(_, id)| *id)
    }

    fn output_name(&self, proxy: &WayluckWmOutputV1) -> Option<String> {
        let log = self.log.lock().unwrap();
        let found = log.outputs.iter().find(|o| o.proxy.as_ref() == Some(proxy));
        found.map(|o| o.name.clone())
    }

    fn workspace_name(&self, proxy: &WayluckWmWorkspaceV1) -> Option<String> {
        let workspaces = self.workspaces.lock().unwrap();
        let found = workspaces.iter().find(|(_, w)| w == proxy);
        found.map(|(name, _)| name.clone())
    }
}

impl Dispatch<WayluckWmManagerV1, ()> for Client {
    fn event(
        client: &mut Self,
        _: &WayluckWmManagerV1,
        event: wayluck_wm_manager_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            // Its scene, on every output (there's one, headless).
            wayluck_wm_manager_v1::Event::Output { id } => {
                let (output, scene) = (id.clone(), client.scene.clone());
                client.send(qh, move |tx| output.show(tx, Some(&scene)));
                client.output.get_or_insert(id);
            }
            // Its one workspace.
            wayluck_wm_manager_v1::Event::PickerOpened => {
                if let Some(output) = client.output.clone() {
                    let (manager, scene) = (client.manager.clone(), client.scene.clone());
                    client.send(qh, move |tx| {
                        manager.picker_offer(tx, &scene, &output, "main".into())
                    });
                }
            }
            wayluck_wm_manager_v1::Event::Seat { id } => client.log.lock().unwrap().seat = Some(id),
            wayluck_wm_manager_v1::Event::Effects { id } => {
                client.log.lock().unwrap().effects = Some(id)
            }
            wayluck_wm_manager_v1::Event::ShareWorkspace { .. } => {
                client.log.lock().unwrap().shared += 1;
            }
            // Placed and focused at once, unless the test places it.
            wayluck_wm_manager_v1::Event::Window { window, id } => {
                if !client.log.lock().unwrap().unplaced {
                    let (x, y, w, h) = PLACE;
                    let (scene, placed) = (client.scene.clone(), window.clone());
                    let seat = client.log.lock().unwrap().seat.clone();
                    client.send(qh, move |tx| {
                        placed.place(tx, &scene, x, y, w, h);
                        if let Some(seat) = &seat {
                            seat.focus(tx, Some(&placed));
                        }
                    });
                }
                client.windows.lock().unwrap().push((window, id));
                client.log.lock().unwrap().windows.push(Heard {
                    id,
                    ..Heard::default()
                });
            }
            wayluck_wm_manager_v1::Event::Ready => client.log.lock().unwrap().ready = true,
            wayluck_wm_manager_v1::Event::Layer { layer } => {
                client.layers.lock().unwrap().push(layer);
                client
                    .log
                    .lock()
                    .unwrap()
                    .layers
                    .push(HeardLayer::default());
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(Client, WayluckWmManagerV1, [
        wayluck_wm_manager_v1::EVT_OUTPUT_OPCODE => (WayluckWmOutputV1, ()),
        wayluck_wm_manager_v1::EVT_WINDOW_OPCODE => (WayluckWmWindowV1, ()),
        wayluck_wm_manager_v1::EVT_SHARE_WORKSPACE_OPCODE => (WayluckWmOutputV1, ()),
        wayluck_wm_manager_v1::EVT_LAYER_OPCODE => (WayluckWmLayerV1, ()),
        wayluck_wm_manager_v1::EVT_SEAT_OPCODE => (WayluckWmSeatV1, ()),
        wayluck_wm_manager_v1::EVT_EFFECTS_OPCODE => (WayluckWmEffectsV1, ()),
    ]);
}

impl Dispatch<WayluckWmWindowV1, ()> for Client {
    fn event(
        client: &mut Self,
        proxy: &WayluckWmWindowV1,
        event: wayluck_wm_window_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        use wayluck_wm_window_v1::Event;
        // The parent's id first: heard() holds the log.
        let parent = match &event {
            Event::Parent { parent } => Some(parent.as_ref().and_then(|p| client.id_of(p))),
            _ => None,
        };
        let workspace = match &event {
            Event::WorkspaceRequest { workspace } => {
                workspace.as_ref().and_then(|w| client.workspace_name(w))
            }
            _ => None,
        };
        let output = match &event {
            Event::FullscreenRequest { output } => {
                output.as_ref().and_then(|o| client.output_name(o))
            }
            _ => None,
        };
        client.heard(proxy, |heard| match event {
            Event::Title { title } => heard.title = title,
            Event::AppId { app_id } => heard.app_id = app_id,
            Event::Parent { .. } => heard.parent = parent.flatten(),
            Event::SizeHints {
                min_width,
                min_height,
                max_width,
                max_height,
            } => heard.size_hints = Some([min_width, min_height, max_width, max_height]),
            Event::FullscreenRequest { .. } => {
                heard.fullscreen_requests.push(true);
                heard.fullscreen_on = output;
            }
            Event::UnfullscreenRequest => heard.fullscreen_requests.push(false),
            Event::PointerEnter => heard.hovered = true,
            Event::PointerLeave => heard.hovered = false,
            Event::Destroyed => heard.closed = true,
            Event::Kind { kind } => heard.kind = kind.into_result().ok().map(u32::from),
            Event::Hints { hints } => heard.hints = hints.into_result().ok().map(|h| h.bits()),
            Event::Attention { on } => heard.attention = Some(on != 0),
            Event::ActivateRequest => heard.activate_requests += 1,
            Event::WorkspaceRequest { .. } => heard.workspace_requests.push(workspace),
            Event::Done => {
                if heard.dones == 0 {
                    heard.at_first_done = Some(Box::new(heard.clone()));
                }
                heard.dones += 1;
            }
            _ => {}
        });
    }
}

impl Dispatch<WayluckWmTransactionV1, ()> for Client {
    fn event(
        client: &mut Self,
        tx: &WayluckWmTransactionV1,
        event: wayluck_wm_transaction_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let mut log = client.log.lock().unwrap();
        match event {
            wayluck_wm_transaction_v1::Event::Applied => log.applied += 1,
            wayluck_wm_transaction_v1::Event::Failed { .. } => log.failed += 1,
        }
        tx.destroy();
        // Answered: what waited for it, in one.
        log.unanswered -= 1;
        if log.unanswered == 0 && !log.later.is_empty() {
            let later = std::mem::take(&mut log.later);
            commit(&mut log, &client.manager, qh, |tx| {
                for build in later {
                    build(tx);
                }
            });
        }
    }
}

impl Dispatch<WayluckWmOutputV1, ()> for Client {
    fn event(
        client: &mut Self,
        proxy: &WayluckWmOutputV1,
        event: wayluck_wm_output_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut log = client.log.lock().unwrap();
        let object = proxy.id().protocol_id();
        if !log.outputs.iter().any(|o| o.object == object) {
            log.outputs.push(HeardOutput {
                object,
                proxy: Some(proxy.clone()),
                ..HeardOutput::default()
            });
        }
        let heard = log.outputs.iter_mut().find(|o| o.object == object).unwrap();
        match event {
            wayluck_wm_output_v1::Event::Name { name } => heard.name = name,
            wayluck_wm_output_v1::Event::Destroyed => heard.removed = true,
            wayluck_wm_output_v1::Event::Geometry {
                x,
                y,
                width,
                height,
            } => heard.geometry = Some((x, y, width, height)),
            wayluck_wm_output_v1::Event::Usable {
                x,
                y,
                width,
                height,
            } => log.usable = Some((x, y, width, height)),
            _ => {}
        }
    }
}

impl Dispatch<WayluckWmLayerV1, ()> for Client {
    fn event(
        client: &mut Self,
        proxy: &WayluckWmLayerV1,
        event: wayluck_wm_layer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let at = (client.layers.lock().unwrap().iter()).position(|l| l == proxy);
        let Some(at) = at else {
            return;
        };
        let mut log = client.log.lock().unwrap();
        let heard = &mut log.layers[at];
        match event {
            wayluck_wm_layer_v1::Event::Namespace { namespace } => heard.namespace = namespace,
            wayluck_wm_layer_v1::Event::Layer { layer } => {
                heard.layer = layer.into_result().ok().map(u32::from)
            }
            wayluck_wm_layer_v1::Event::Output { output } => heard.on_output = output.is_some(),
            wayluck_wm_layer_v1::Event::Done => heard.dones += 1,
            wayluck_wm_layer_v1::Event::Destroyed => heard.closed = true,
        }
    }
}

impl Dispatch<WayluckWmSceneV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WayluckWmSceneV1,
        _: wayluck_wm_scene_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WayluckWmOutlineV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WayluckWmOutlineV1,
        _: wayluck_wm_outline_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WayluckWmWorkspaceV1, ()> for Client {
    fn event(
        client: &mut Self,
        proxy: &WayluckWmWorkspaceV1,
        event: wayluck_wm_workspace_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wayluck_wm_workspace_v1::Event::ActivateRequest = event;
        if let Some(name) = client.workspace_name(proxy) {
            client.log.lock().unwrap().workspaces_asked.push(name);
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for Client {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WayluckWmSeatV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WayluckWmSeatV1,
        _: wayluck_wm_seat_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WayluckWmEffectsV1, ()> for Client {
    fn event(
        _: &mut Self,
        _: &WayluckWmEffectsV1,
        _: wayluck_wm_effects_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
