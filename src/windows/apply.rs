use super::{
    Setting,
    animation::{Animation, Motion},
    atomic::{PATIENCE, Redraw},
};
use crate::{
    Wayluck,
    entities::{
        EffectsId, Entity, LayerId, OutlineId, OutputId, SceneId, SeatId, WindowId,
        WindowManagerId, WorkspaceId, outlines::OutlineChange, workspaces::WorkspaceChange,
    },
    layers::look::LookChange,
    render::{
        Border,
        blur::{Mode, Strength},
        rounded::Outline,
        shadow::{Shadow, Spec},
    },
    wm::protocol::{
        wayluck_wm_scene_v1::WayluckWmSceneV1, wayluck_wm_transaction_v1::WayluckWmTransactionV1,
    },
};
use smithay::{
    backend::input::InputTime,
    output::Output,
    reexports::wayland_protocols::xdg::shell::server::xdg_toplevel,
    utils::{Logical, Point, Rectangle, Serial, Size},
    wayland::shell::xdg::{ToplevelStateSet, ToplevelSurface},
    xwayland::X11Surface,
};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

pub enum Change {
    Window(WindowId, WindowChange),
    Scene(SceneId, SceneChange),
    Outline(OutlineId, OutlineChange),
    Output(OutputId, OutputChange),
    Layer(LayerId, LookChange),
    Workspace(WorkspaceId, WorkspaceChange),
    Seat(SeatId, SeatChange),
    Effects(EffectsId, EffectsChange),
    Manager(WindowManagerId, ManagerChange),
}

pub enum WindowChange {
    Place(SceneId, Rectangle<i32, Logical>),
    Hide,
    LeaveTo(Rectangle<i32, Logical>),
    /// None: on every workspace.
    Workspace(Option<WorkspaceId>),
    /// Width, colours (0xAARRGGBB: top, right, bottom, left), radius.
    Border(u32, [u32; 4], u32),
    Tiled(u32),
    Fullscreen(bool),
    Shadow(Spec),
    Blur(Mode),
    Close,
    Animation(Option<Setting>),
    Instant,
    StartFrom(Rectangle<i32, Logical>),
}

pub enum SceneChange {
    Size(Size<i32, Logical>),
    Outlines,
    Outline(Outline),
}

pub enum OutputChange {
    Show(Option<SceneId>),
}

pub enum SeatChange {
    Focus(Option<WindowId>),
    /// XKB's model, layout, variant and options.
    Keymap([String; 4]),
    Layout(u32),
    GrabPointer(bool),
    WarpPointer(Point<f64, Logical>),
}

pub enum EffectsChange {
    Animation(Setting),
    Blur(Strength),
}

pub enum ManagerChange {
    Name(String),
    PickerOffer(WayluckWmSceneV1, Output, String),
}

impl Change {
    pub fn object(&self) -> Entity {
        match *self {
            Change::Window(id, _) => id.into(),
            Change::Scene(id, _) => id.into(),
            Change::Outline(id, _) => id.into(),
            Change::Output(id, _) => id.into(),
            Change::Layer(id, _) => id.into(),
            Change::Workspace(id, _) => id.into(),
            Change::Seat(id, _) => id.into(),
            Change::Effects(id, _) => id.into(),
            Change::Manager(id, _) => id.into(),
        }
    }
}

impl Wayluck {
    pub fn apply(
        &mut self,
        changes: Vec<Change>,
        tx: WayluckWmTransactionV1,
    ) -> Result<(), &'static str> {
        for change in &changes {
            self.check(change, &changes)?;
        }
        let changed: HashSet<Entity> = changes.iter().map(Change::object).collect();
        if self.in_flight(&changed) {
            return Err("it changes what an unanswered transaction changes");
        }
        let waiting = self.tell_clients(&changes);
        if waiting.is_empty() {
            self.show(changes);
            tx.applied();
        } else {
            self.wait_for(waiting, changes, tx, changed);
        }
        Ok(())
    }

    fn check(&self, change: &Change, changes: &[Change]) -> Result<(), &'static str> {
        let scene_exists = |s: &SceneId| self.scenes.exists(*s);
        match change {
            Change::Window(id, change) => {
                if self.windows.get(*id).is_none() {
                    return Err("a window in it is gone");
                }
                match change {
                    WindowChange::Place(scene, _) if !scene_exists(scene) => {
                        return Err("a scene in it is gone");
                    }
                    WindowChange::Place(_, rect)
                    | WindowChange::StartFrom(rect)
                    | WindowChange::LeaveTo(rect)
                        if rect.size.w <= 0 || rect.size.h <= 0 =>
                    {
                        return Err("a size isn't positive");
                    }
                    WindowChange::StartFrom(_) if placed(changes, *id).is_none() => {
                        return Err("a window starting from somewhere isn't placed");
                    }
                    WindowChange::Workspace(Some(w)) if !self.workspaces.exists(*w) => {
                        return Err("a workspace in it is gone");
                    }
                    _ => {}
                }
            }
            Change::Scene(id, _) | Change::Output(_, OutputChange::Show(Some(id)))
                if !scene_exists(id) =>
            {
                return Err("a scene in it is gone");
            }
            Change::Outline(id, _) if !self.entities.exists((*id).into()) => {
                return Err("an outline in it is gone");
            }
            Change::Outline(_, OutlineChange::Place(scene, _)) if !scene_exists(scene) => {
                return Err("a scene in it is gone");
            }
            Change::Outline(
                _,
                OutlineChange::Place(_, rect)
                | OutlineChange::StartFrom(rect)
                | OutlineChange::LeaveTo(rect),
            ) if rect.size.w <= 0 || rect.size.h <= 0 => {
                return Err("a size isn't positive");
            }
            Change::Outline(id, OutlineChange::StartFrom(_)) if !outline_placed(changes, *id) => {
                return Err("an outline starting from somewhere isn't placed");
            }
            Change::Workspace(id, _) if !self.workspaces.exists(*id) => {
                return Err("a workspace in it is gone");
            }
            Change::Seat(_, SeatChange::Focus(Some(id))) if self.windows.get(*id).is_none() => {
                return Err("a window in it is gone");
            }
            Change::Seat(_, SeatChange::Keymap(names)) if !self.keymap_exists(names) => {
                return Err("XKB can't make the keymap");
            }
            _ => {}
        }
        Ok(())
    }

    fn tell_clients(&mut self, changes: &[Change]) -> HashMap<WindowId, Redraw> {
        let mut resized = Vec::new();
        let mut x_resized = Vec::new();
        for change in changes {
            let Change::Window(id, change) = change else {
                continue;
            };
            let id = *id;
            let window = self.windows.get(id).unwrap();
            match *change {
                WindowChange::Place(_, rect) => {
                    let instant = instant(changes, id);
                    if let Some(toplevel) = window.toplevel() {
                        if resize_toplevel(toplevel, rect.size, instant) {
                            resized.push(id);
                        }
                    } else if let Some(x11) = window.x11_surface()
                        && let Some(size) = resize_x11(x11, rect.size, instant)
                    {
                        x_resized.push((id, size));
                    }
                    self.windows.decided.insert(id);
                }
                WindowChange::Hide | WindowChange::LeaveTo(_) => {
                    self.windows.decided.insert(id);
                }
                // X has no tiled state to tell.
                WindowChange::Tiled(edges) => {
                    if let Some(toplevel) = window.toplevel() {
                        toplevel.with_pending_state(|s| set_tiled(&mut s.states, edges));
                    }
                }
                WindowChange::Fullscreen(on) => {
                    if let Some(toplevel) = window.toplevel() {
                        toplevel.with_pending_state(|s| set_state(&mut s.states, FULLSCREEN, on));
                    } else if let Some(x11) = window.x11_surface()
                        && let Err(e) = x11.set_fullscreen(on)
                    {
                        tracing::debug!("X: can't tell window {}: {e}", x11.window_id());
                    }
                }
                _ => {}
            }
        }
        let serials = self.send_configures();
        (resized.into_iter())
            .filter_map(|id| serials.get(&id).map(|s| (id, Redraw::Acked(*s))))
            .chain((x_resized.into_iter()).map(|(id, size)| (id, Redraw::Synced(size))))
            .collect()
    }

    fn send_configures(&mut self) -> HashMap<WindowId, Serial> {
        let mut sent = HashMap::new();
        for (id, window) in &self.windows.by_id {
            let Some(toplevel) = window.toplevel() else {
                continue;
            };
            let serial = if toplevel.is_initial_configure_sent() {
                toplevel.send_pending_configure()
            } else if self.windows.waiting.contains(id) && self.windows.decided.contains(id) {
                Some(toplevel.send_configure())
            } else {
                None
            };
            if let Some(serial) = serial {
                sent.insert(*id, serial);
            }
        }
        let decided = &self.windows.decided;
        self.windows.waiting.retain(|id| !decided.contains(id));
        sent
    }

    /// A window, scene or workspace gone meanwhile is skipped.
    pub fn show(&mut self, changes: Vec<Change>) {
        // Where things are first: the rest applies to windows where they are now.
        let now = Instant::now();
        for change in &changes {
            match *change {
                Change::Window(id, WindowChange::Place(scene, rect)) => {
                    self.place(id, scene, rect, &changes, now);
                }
                Change::Window(id, WindowChange::Hide) => self.hide(id),
                Change::Window(id, WindowChange::LeaveTo(to)) => {
                    self.leave_to(id, to, instant(&changes, id), now);
                }
                Change::Outline(id, OutlineChange::Place(scene, rect)) => {
                    let setting = self.outline_animation(id, &changes);
                    let start = outline_start(&changes, id);
                    self.outlines.place(id, scene, rect, start, setting, now);
                }
                Change::Outline(id, OutlineChange::Hide) => self.outlines.take_out(id),
                Change::Outline(id, OutlineChange::LeaveTo(to)) => {
                    let setting = self.outline_animation(id, &changes);
                    self.outlines.leave_to(id, to, setting, now);
                }
                Change::Output(id, OutputChange::Show(scene)) => {
                    if let Some(output) = self.outputs.get(id).cloned() {
                        self.scenes.show(&output, scene);
                    }
                }
                Change::Scene(id, SceneChange::Size(size)) => self.scenes.set_size(id, size),
                _ => {}
            }
        }
        self.sync_space();
        let workspaces_changed = (changes.iter()).any(|c| {
            matches!(
                c,
                Change::Workspace(..) | Change::Window(_, WindowChange::Workspace(_))
            )
        });
        let offered = (changes.iter())
            .any(|c| matches!(c, Change::Manager(_, ManagerChange::PickerOffer(..))));
        if offered {
            self.clear_offers();
        }
        for change in changes {
            match change {
                Change::Window(id, change) => self.show_window(id, change),
                Change::Scene(id, change) => self.show_scene(id, change),
                Change::Outline(id, change) => self.outlines.change(id, change),
                Change::Output(..) => {}
                Change::Layer(id, change) => {
                    if self.entities.exists(id.into()) {
                        self.layers.looks.entry(id).or_default().change(change);
                    }
                }
                Change::Workspace(id, change) => self.workspaces.change(id, change),
                Change::Seat(_, change) => self.show_seat(change),
                Change::Effects(_, change) => self.show_effects(change),
                Change::Manager(_, change) => self.show_manager(change),
            }
        }
        if workspaces_changed {
            self.workspaces_changed();
        }
        if offered {
            self.offers_done();
        }
        self.taskbars_changed();
    }

    fn place(
        &mut self,
        id: WindowId,
        scene: SceneId,
        rect: Rectangle<i32, Logical>,
        changes: &[Change],
        now: Instant,
    ) {
        if self.windows.get(id).is_none() {
            return;
        }
        let leaving =
            (self.windows.animated_at(id, now)).filter(|_| self.scenes.is_leaving(scene, id));
        let start = start_from(changes, id).filter(|_| leaving.is_none());
        let instant = instant(changes, id);
        let going =
            (self.windows.animations.get(&id)).is_some_and(|a| a.to == rect && a.at(now).is_some());
        let same_scene = matches!(self.windows.placed.get(&id), Some((s, _)) if *s == scene);
        if going && same_scene && start.is_none() && !instant {
            return;
        }
        let from = leaving.or(start).or(self.drawn_in(id, scene, now));
        // On a spring, it goes on at the speed it had
        let speed = (self.windows.animations.get(&id))
            .filter(|_| start.is_none())
            .map_or([0.0; 4], |a| a.speed(now));
        self.scenes.place(scene, id, rect.loc);
        self.windows.placed_at(id, scene, rect);
        self.windows.animations.remove(&id);
        let setting = self.windows.animation_for(id).filter(|_| !instant);
        if let (Some(from), Some(setting)) = (from, setting)
            && from != rect
        {
            let animation = Animation {
                from,
                to: rect,
                start: now,
                motion: Motion::new(setting, speed),
                ids: Default::default(),
            };
            self.windows.animations.insert(id, animation);
        }
    }

    fn leave_to(&mut self, id: WindowId, to: Rectangle<i32, Logical>, instant: bool, now: Instant) {
        let from = (self.windows.placed.get(&id).copied())
            .and_then(|(scene, _)| self.drawn_in(id, scene, now));
        let setting = self.windows.animation_for(id).filter(|_| !instant);
        let (Some(from), Some(setting)) = (from, setting) else {
            return self.hide(id);
        };
        let speed = (self.windows.animations.get(&id)).map_or([0.0; 4], |a| a.speed(now));
        let animation = Animation {
            from,
            to,
            start: now,
            motion: Motion::new(setting, speed),
            ids: Default::default(),
        };
        self.scenes.leave(id);
        self.windows.placed.remove(&id);
        self.windows.animations.insert(id, animation);
    }

    fn outline_animation(&self, id: OutlineId, changes: &[Change]) -> Option<Setting> {
        let instant = (changes.iter())
            .any(|c| matches!(*c, Change::Outline(o, OutlineChange::Instant) if o == id));
        self.windows.default_animation().filter(|_| !instant)
    }

    fn hide(&mut self, id: WindowId) {
        self.scenes.take_out(id);
        self.windows.placed.remove(&id);
        self.windows.animations.remove(&id);
    }

    fn show_window(&mut self, id: WindowId, change: WindowChange) {
        if self.windows.get(id).is_none() {
            return;
        }
        match change {
            WindowChange::Border(width, colors, radius) => {
                (self.windows.borders.entry(id))
                    .and_modify(|b| b.set(width, colors, radius))
                    .or_insert_with(|| Border::new(width, colors, radius));
                self.x_frame_changed(id);
            }
            WindowChange::Shadow(spec) => {
                (self.windows.shadows.entry(id))
                    .and_modify(|s| s.set(spec))
                    .or_insert_with(|| Shadow::new(spec));
            }
            WindowChange::Workspace(workspace) => self.windows.set_workspace(id, workspace),
            WindowChange::Blur(mode) => {
                self.windows.blurs.insert(id, mode);
            }
            WindowChange::Fullscreen(true) => {
                self.windows.fullscreen.insert(id);
            }
            WindowChange::Fullscreen(false) => {
                self.windows.fullscreen.remove(&id);
            }
            WindowChange::Close => self.close_window(id),
            WindowChange::Animation(setting) => self.windows.set_curve(Some(id), setting),
            // Told already, or shown first.
            WindowChange::Place(..)
            | WindowChange::Hide
            | WindowChange::LeaveTo(_)
            | WindowChange::Tiled(_)
            | WindowChange::Instant
            | WindowChange::StartFrom(_) => {}
        }
    }

    fn show_scene(&mut self, id: SceneId, change: SceneChange) {
        match change {
            SceneChange::Outlines => self.scenes.clear_outlines(id),
            SceneChange::Outline(outline) => self.scenes.add_outline(id, outline),
            SceneChange::Size(_) => {} // shown first
        }
    }

    fn show_seat(&mut self, change: SeatChange) {
        match change {
            // The window manager's own windows don't take the keyboard.
            SeatChange::Focus(id) => {
                let id =
                    id.filter(|id| self.windows.get(*id).is_some() && !self.windows.is_owned(*id));
                self.focus(id);
                if let Some(id) = id {
                    self.attention_seen(id);
                }
            }
            SeatChange::Keymap([model, layout, variant, options]) => {
                self.set_keymap(&model, &layout, &variant, &options);
            }
            SeatChange::Layout(index) => self.set_layout(index),
            SeatChange::GrabPointer(grabbed) => self.wm.pointer_grabbed = grabbed,
            SeatChange::WarpPointer(at) => self.move_pointer(at, InputTime::now()),
        }
    }

    fn show_effects(&mut self, change: EffectsChange) {
        match change {
            EffectsChange::Animation(setting) => self.windows.set_curve(None, Some(setting)),
            EffectsChange::Blur(strength) => self.windows.blur = strength,
        }
    }

    fn show_manager(&mut self, change: ManagerChange) {
        match change {
            ManagerChange::Name(name) => {
                self.wm.name = Some(name);
                self.x_name_changed();
            }
            ManagerChange::PickerOffer(scene, output, name) => {
                self.offer_workspace(scene, output, name);
            }
        }
    }

    fn drawn_in(
        &self,
        id: WindowId,
        scene: SceneId,
        now: Instant,
    ) -> Option<Rectangle<i32, Logical>> {
        let (placed_in, placed_at) = *self.windows.placed.get(&id)?;
        (placed_in == scene).then(|| self.windows.animated_at(id, now).unwrap_or(placed_at))
    }
}

fn placed(changes: &[Change], id: WindowId) -> Option<Rectangle<i32, Logical>> {
    changes.iter().find_map(|c| match *c {
        Change::Window(w, WindowChange::Place(_, rect)) if w == id => Some(rect),
        _ => None,
    })
}

fn outline_placed(changes: &[Change], id: OutlineId) -> bool {
    (changes.iter()).any(|c| matches!(*c, Change::Outline(o, OutlineChange::Place(..)) if o == id))
}

fn outline_start(changes: &[Change], id: OutlineId) -> Option<Rectangle<i32, Logical>> {
    changes.iter().find_map(|c| match *c {
        Change::Outline(o, OutlineChange::StartFrom(rect)) if o == id => Some(rect),
        _ => None,
    })
}

fn start_from(changes: &[Change], id: WindowId) -> Option<Rectangle<i32, Logical>> {
    changes.iter().find_map(|c| match *c {
        Change::Window(w, WindowChange::StartFrom(rect)) if w == id => Some(rect),
        _ => None,
    })
}

fn instant(changes: &[Change], id: WindowId) -> bool {
    (changes.iter()).any(|c| matches!(*c, Change::Window(w, WindowChange::Instant) if w == id))
}

fn resize_toplevel(toplevel: &ToplevelSurface, size: Size<i32, Logical>, instant: bool) -> bool {
    let new = !toplevel.is_initial_configure_sent();
    let before = toplevel.with_pending_state(|s| s.size.replace(size));
    new || (before != Some(size) && !instant)
}

fn resize_x11(
    x11: &X11Surface,
    size: Size<i32, Logical>,
    instant: bool,
) -> Option<Size<i32, Logical>> {
    let rect = Rectangle::new(x11.last_configure().loc, size);
    let before = x11.pending_configure().unwrap_or(x11.last_configure()).size;
    let synced = x11.sync_request_supported() && before != size && !instant;
    let told = if synced {
        x11.configure_with_sync(rect, Some(PATIENCE))
    } else {
        x11.configure(rect)
    };
    match told {
        Ok(()) => synced.then_some(size),
        Err(e) => {
            tracing::debug!("X: can't resize window {}: {e}", x11.window_id());
            None
        }
    }
}

const FULLSCREEN: xdg_toplevel::State = xdg_toplevel::State::Fullscreen;

fn set_state(states: &mut ToplevelStateSet, state: xdg_toplevel::State, on: bool) {
    if on {
        states.set(state);
    } else {
        states.unset(state);
    }
}

/// The protocol's edges bits as xdg_toplevel's tiled states.
fn set_tiled(states: &mut ToplevelStateSet, edges: u32) {
    for (bit, state) in [
        (1, xdg_toplevel::State::TiledTop),
        (2, xdg_toplevel::State::TiledBottom),
        (4, xdg_toplevel::State::TiledLeft),
        (8, xdg_toplevel::State::TiledRight),
    ] {
        set_state(states, state, edges & bit != 0);
    }
}
