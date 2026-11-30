use super::{
    Setting,
    animation::{Animation, Motion},
    atomic::{PATIENCE, Redraw},
};
use crate::{
    Wayluck,
    entities::{Entity, LayerId, SceneId, WindowId, WorkspaceId, workspaces::WorkspaceChange},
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
    wayland::shell::xdg::ToplevelStateSet,
};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

pub enum Change {
    Place(SceneId, WindowId, Rectangle<i32, Logical>),
    Layer(LayerId, LookChange),
    Workspace(WorkspaceId, WorkspaceChange),
    WindowWorkspace(WindowId, Option<WorkspaceId>),
    Hide(WindowId),
    Show(Output, Option<SceneId>),
    SceneSize(SceneId, Size<i32, Logical>),
    Focus(Option<WindowId>),
    Border(WindowId, u32, [u32; 4], u32),
    Tiled(WindowId, u32),
    Fullscreen(WindowId, bool),
    Outlines(SceneId),
    Outline(SceneId, Outline),
    Instant(Option<WindowId>),
    StartFrom(WindowId, Rectangle<i32, Logical>),
    Shadow(WindowId, Spec),
    Blur(WindowId, Mode),
    Close(WindowId),
    Animation(Option<WindowId>, Option<Setting>),
    BlurStrength(Strength),
    Name(String),
    Keymap([String; 4]),
    Layout(u32),
    GrabPointer(bool),
    WarpPointer(Point<f64, Logical>),
    PickerOffer(WayluckWmSceneV1, Output, String),
}

impl Wayluck {
    pub fn apply(
        &mut self,
        changes: Vec<Change>,
        changed: HashSet<Entity>,
        tx: WayluckWmTransactionV1,
    ) -> Result<(), &'static str> {
        // Check everything first, so nothing is half done.
        for change in &changes {
            let scene = match change {
                Change::Place(scene, ..)
                | Change::SceneSize(scene, _)
                | Change::Outlines(scene)
                | Change::Outline(scene, _)
                | Change::Show(_, Some(scene)) => Some(*scene),
                _ => None,
            };
            if scene.is_some_and(|s| !self.scenes.exists(s)) {
                return Err("a scene in it is gone");
            }
            let workspace = match change {
                Change::Workspace(workspace, _) | Change::WindowWorkspace(_, Some(workspace)) => {
                    Some(*workspace)
                }
                _ => None,
            };
            if workspace.is_some_and(|w| !self.workspaces.exists(w)) {
                return Err("a workspace in it is gone");
            }
            let id = match change {
                Change::Place(_, id, _)
                | Change::Hide(id)
                | Change::WindowWorkspace(id, _)
                | Change::Focus(Some(id))
                | Change::Border(id, ..)
                | Change::Shadow(id, _)
                | Change::Blur(id, _)
                | Change::Fullscreen(id, _)
                | Change::StartFrom(id, _)
                | Change::Instant(Some(id))
                | Change::Close(id)
                | Change::Animation(Some(id), _)
                | Change::Tiled(id, _) => *id,
                Change::Focus(None)
                | Change::Show(..)
                | Change::SceneSize(..)
                | Change::Layer(..)
                | Change::Workspace(..)
                | Change::Instant(None)
                | Change::Outline(..)
                | Change::Animation(None, _)
                | Change::BlurStrength(_)
                | Change::Name(_)
                | Change::Layout(_)
                | Change::GrabPointer(_)
                | Change::WarpPointer(_)
                | Change::PickerOffer(..)
                | Change::Outlines(_) => continue,
                Change::Keymap(names) => {
                    if !self.keymap_exists(names) {
                        return Err("XKB can't make the keymap");
                    }
                    continue;
                }
            };
            if self.windows.get(id).is_none() {
                return Err("a window in it is gone");
            }
            if let Change::Place(_, _, rect) | Change::StartFrom(_, rect) = change
                && (rect.size.w <= 0 || rect.size.h <= 0)
            {
                return Err("a size isn't positive");
            }
            if let Change::StartFrom(id, _) = *change
                && !changes
                    .iter()
                    .any(|c| matches!(c, Change::Place(_, p, _) if *p == id))
            {
                return Err("a window starting from somewhere isn't placed");
            }
        }

        if self.in_flight(&changed) {
            return Err("it changes what an unanswered transaction changes");
        }

        // Placed instantly: shown where it goes at once.
        let instant = |id: WindowId| {
            (changes.iter()).any(|c| matches!(*c, Change::Instant(w) if w.is_none_or(|w| w == id)))
        };

        // What clients are told.
        let mut resized = Vec::new();
        let mut x_resized = Vec::new();
        for change in &changes {
            match *change {
                Change::Place(_, id, rect) => {
                    let window = self.windows.get(id).unwrap();
                    if let Some(toplevel) = window.toplevel() {
                        // What's shown waits for its redraw, unless it's placed
                        // instantly: its client catches up. A new one's first
                        // is always waited for: there's never room shown empty for it.
                        let new = !toplevel.is_initial_configure_sent();
                        let before = toplevel.with_pending_state(|s| s.size.replace(rect.size));
                        if new || (before != Some(rect.size) && !instant(id)) {
                            resized.push(id);
                        }
                    } else if let Some(x11) = window.x11_surface() {
                        // Told its size at once; where it goes, it hears when
                        // it's shown there. One that says when
                        // it has drawn at a new size is waited for as a
                        // Wayland window is (and not longer: its commits are
                        // held back in Xwayland till then).
                        let rect = Rectangle::new(x11.last_configure().loc, rect.size);
                        let size = x11.pending_configure().unwrap_or(x11.last_configure()).size;
                        let synced =
                            x11.sync_request_supported() && size != rect.size && !instant(id);
                        let told = if synced {
                            x11.configure_with_sync(rect, Some(PATIENCE))
                        } else {
                            x11.configure(rect)
                        };
                        match told {
                            Ok(()) if synced => x_resized.push((id, rect.size)),
                            Ok(()) => {}
                            Err(e) => {
                                tracing::debug!("X: can't resize window {}: {e}", x11.window_id())
                            }
                        }
                    }
                    self.windows.decided.insert(id);
                }
                Change::Hide(id) => {
                    self.windows.decided.insert(id);
                }
                // X has no tiled state to tell.
                Change::Tiled(id, edges) => {
                    if let Some(toplevel) = self.windows.get(id).unwrap().toplevel() {
                        toplevel.with_pending_state(|s| set_tiled(&mut s.states, edges));
                    }
                }
                Change::Fullscreen(id, on) => {
                    let window = self.windows.get(id).unwrap();
                    if let Some(toplevel) = window.toplevel() {
                        toplevel.with_pending_state(|s| {
                            if on {
                                s.states.set(xdg_toplevel::State::Fullscreen);
                            } else {
                                s.states.unset(xdg_toplevel::State::Fullscreen);
                            }
                        });
                    } else if let Some(x11) = window.x11_surface()
                        && let Err(e) = x11.set_fullscreen(on)
                    {
                        tracing::debug!("X: can't tell window {}: {e}", x11.window_id());
                    }
                }
                Change::Focus(_)
                | Change::Outlines(_)
                | Change::Outline(..)
                | Change::Border(..)
                | Change::Shadow(..)
                | Change::Blur(..)
                | Change::Layer(..)
                | Change::Workspace(..)
                | Change::WindowWorkspace(..)
                | Change::Show(..)
                | Change::Instant(_)
                | Change::StartFrom(..)
                | Change::Close(_)
                | Change::Animation(..)
                | Change::BlurStrength(_)
                | Change::Name(_)
                | Change::Keymap(_)
                | Change::Layout(_)
                | Change::GrabPointer(_)
                | Change::WarpPointer(_)
                | Change::PickerOffer(..)
                | Change::SceneSize(..) => {}
            }
        }
        let serials = self.send_configures();

        let waiting: HashMap<_, _> = (resized.into_iter())
            .filter_map(|id| serials.get(&id).map(|s| (id, Redraw::Acked(*s))))
            .chain((x_resized.into_iter()).map(|(id, size)| (id, Redraw::Synced(size))))
            .collect();
        if waiting.is_empty() {
            self.show(changes);
            tx.applied();
        } else {
            self.wait_for(waiting, changes, tx, changed);
        }
        Ok(())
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

    pub fn show(&mut self, changes: Vec<Change>) {
        let now = Instant::now();
        let instant = |id: WindowId| {
            let instant =
                |c: &Change| matches!(*c, Change::Instant(w) if w.is_none_or(|w| w == id));
            changes.iter().any(instant)
        };
        let starts: HashMap<_, _> = (changes.iter())
            .filter_map(|c| match *c {
                Change::StartFrom(id, from) => Some((id, from)),
                _ => None,
            })
            .collect();
        for change in &changes {
            match *change {
                Change::Place(scene, id, rect) => {
                    if self.windows.get(id).is_some() {
                        // Placed again where it's going: it keeps going.
                        let going = (self.windows.animations.get(&id))
                            .is_some_and(|a| a.to == rect && a.at(now).is_some());
                        let same_scene =
                            matches!(self.windows.placed.get(&id), Some((s, _)) if *s == scene);
                        if going && same_scene && !starts.contains_key(&id) && !instant(id) {
                            continue;
                        }
                        let from = starts.get(&id).copied().or(self.drawn_in(id, scene, now));
                        // On a spring, it goes on at the speed it had (where it's
                        // said to start from, it starts still).
                        let speed = (self.windows.animations.get(&id))
                            .filter(|_| !starts.contains_key(&id))
                            .map_or([0.0; 4], |a| a.speed(now));
                        self.scenes.place(scene, id, rect.loc);
                        self.windows.placed_at(id, scene, rect);
                        self.windows.animations.remove(&id);
                        let setting = self.windows.animation_for(id).filter(|_| !instant(id));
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
                }
                Change::Hide(id) => {
                    self.scenes.take_out(id);
                    self.windows.placed.remove(&id);
                    self.windows.animations.remove(&id);
                }
                Change::Show(ref output, scene) => {
                    self.scenes.show(output, scene);
                }
                Change::SceneSize(scene, size) => self.scenes.set_size(scene, size),
                _ => {}
            }
        }
        self.sync_space();
        let mut workspaces_changed = false;
        let mut offered = false;
        for change in changes {
            match change {
                Change::Outlines(scene) => self.scenes.clear_outlines(scene),
                Change::Outline(scene, outline) => self.scenes.add_outline(scene, outline),
                // The window manager's own windows don't take the keyboard.
                Change::Focus(id) => {
                    let id = id.filter(|id| {
                        self.windows.get(*id).is_some() && !self.windows.is_owned(*id)
                    });
                    self.focus(id);
                    if let Some(id) = id {
                        self.attention_seen(id);
                    }
                }
                Change::Border(id, width, colors, radius) => {
                    if self.windows.get(id).is_some() {
                        self.windows
                            .borders
                            .entry(id)
                            .and_modify(|b| b.set(width, colors, radius))
                            .or_insert_with(|| Border::new(width, colors, radius));
                        self.x_frame_changed(id);
                    }
                }
                Change::Shadow(id, spec) => {
                    if self.windows.get(id).is_some() {
                        self.windows
                            .shadows
                            .entry(id)
                            .and_modify(|s| s.set(spec))
                            .or_insert_with(|| Shadow::new(spec));
                    }
                }
                Change::Layer(id, change) => {
                    if self.entities.exists(id.into()) {
                        self.layers.looks.entry(id).or_default().change(change);
                    }
                }
                Change::Workspace(id, change) => {
                    self.workspaces.change(id, change);
                    workspaces_changed = true;
                }
                Change::WindowWorkspace(id, workspace) => {
                    if self.windows.get(id).is_some() {
                        self.windows.set_workspace(id, workspace);
                        workspaces_changed = true;
                    }
                }
                Change::Blur(id, mode) => {
                    if self.windows.get(id).is_some() {
                        self.windows.blurs.insert(id, mode);
                    }
                }
                Change::Fullscreen(id, on) => {
                    if !on {
                        self.windows.fullscreen.remove(&id);
                    } else if self.windows.get(id).is_some() {
                        self.windows.fullscreen.insert(id);
                    }
                }
                Change::Close(id) => self.close_window(id),
                Change::Animation(id, setting) => self.windows.set_curve(id, setting),
                Change::BlurStrength(strength) => self.windows.blur = strength,
                Change::Name(name) => {
                    self.wm.name = Some(name);
                    self.x_name_changed();
                }
                Change::Keymap([model, layout, variant, options]) => {
                    self.set_keymap(&model, &layout, &variant, &options);
                }
                Change::Layout(index) => self.set_layout(index),
                Change::GrabPointer(grabbed) => self.wm.pointer_grabbed = grabbed,
                Change::WarpPointer(at) => self.move_pointer(at, InputTime::now()),
                Change::PickerOffer(scene, output, name) => {
                    if !offered {
                        offered = true;
                        self.clear_offers();
                    }
                    self.offer_workspace(scene, output, name);
                }
                Change::Place(..)
                | Change::Hide(_)
                | Change::Show(..)
                | Change::SceneSize(..)
                | Change::Tiled(..)
                | Change::Instant(_)
                | Change::StartFrom(..) => {} // told already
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

/// The protocol's edges bits as xdg_toplevel's tiled states.
fn set_tiled(states: &mut ToplevelStateSet, edges: u32) {
    for (bit, state) in [
        (1, xdg_toplevel::State::TiledTop),
        (2, xdg_toplevel::State::TiledBottom),
        (4, xdg_toplevel::State::TiledLeft),
        (8, xdg_toplevel::State::TiledRight),
    ] {
        if edges & bit != 0 {
            states.set(state);
        } else {
            states.unset(state);
        }
    }
}
