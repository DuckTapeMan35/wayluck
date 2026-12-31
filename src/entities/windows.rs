use crate::{
    Wayluck,
    capture::image_capture,
    entities::{SceneId, WindowId, WorkspaceId},
    render::{
        Border,
        blur::{self, Mode},
        rounded::ClipIds,
        shadow::Shadow,
    },
    windows::{Kind, Setting, animation},
    wm::scenes,
};
use smithay::{
    desktop::Window,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::{Logical, Point, Rectangle, Size},
    wayland::{
        compositor::{add_pre_commit_hook, with_states},
        seat::WaylandFocus,
    },
    xwayland::{X11Surface, xwm::WmWindowType},
};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

impl WindowId {
    pub fn spawn(state: &mut Wayluck, window: Window) -> WindowId {
        let id = WindowId::new(&mut state.entities);
        state.windows.insert(id, window.clone());
        if let Some(surface) = window.wl_surface() {
            add_pre_commit_hook::<Wayluck, _>(&surface, |state, _, surface| {
                state.hold_back(surface)
            });
        }
        if state.wm.manager.is_none() {
            let at = scenes::cascade(state.windows.len() - 1);
            state.scenes.place(state.own_scene, id, at);
            state.sync_space();
        }
        id
    }

    pub fn deinit(self, state: &mut Wayluck) {
        state.scenes.take_out(self);
        state.unlist_window(self);
        state.stop_capture_sessions(&image_capture::Source::Window(self));
        if let Some(window) = state.windows.remove(self) {
            state.space.unmap_elem(&window);
            state.queue_redraw();
        }
        state.stop_waiting_for(self);
        state.wm_window_closed(self);
    }
}

#[derive(Default)]
pub struct Windows {
    pub by_id: HashMap<WindowId, Window>,
    pub borders: HashMap<WindowId, Border>,
    pub shadows: HashMap<WindowId, Shadow>,
    pub blurs: HashMap<WindowId, Mode>,
    pub blur: blur::Strength,
    pub asked_attention: HashSet<WindowId>,
    pub behind: HashMap<WindowId, blur::Behind>,
    pub decided: HashSet<WindowId>,
    pub waiting: HashSet<WindowId>,
    pub focused: Option<WindowId>,
    pub fullscreen: HashSet<WindowId>,
    /// The window manager's own: never focused, never listed.
    pub owned: HashSet<WindowId>,
    pub animations: HashMap<WindowId, animation::Animation>,
    pub placed: HashMap<WindowId, (SceneId, Rectangle<i32, Logical>)>,
    /// Resized from the left, top: drawn from the right, bottom meanwhile.
    pub from_end: HashMap<WindowId, (bool, bool)>,
    pub animation: Option<Setting>,
    pub animation_of: HashMap<WindowId, Setting>,
    /// None: on every workspace.
    pub workspaces: HashMap<WindowId, Option<WorkspaceId>>,
}

impl Windows {
    fn insert(&mut self, id: WindowId, window: Window) {
        if let Some(surface) = window.wl_surface() {
            with_states(&surface, |s| s.data_map.insert_if_missing(|| id));
        }
        self.by_id.insert(id, window);
    }

    /// The window id belongs to.
    pub fn parent(&self, id: WindowId) -> Option<WindowId> {
        let window = self.get(id)?;
        if let Some(x11) = window.x11_surface() {
            let parent = x11.is_transient_for()?;
            return (self.by_id.iter())
                .find(|(_, w)| w.x11_surface().is_some_and(|p| p.window_id() == parent))
                .map(|(id, _)| *id);
        }
        Self::id_of(&window.toplevel()?.parent()?)
    }

    pub fn wants_attention(&self, id: WindowId) -> bool {
        let x11 = self.get(id).and_then(|w| w.x11_surface().cloned());
        let x_wants =
            x11.is_some_and(|x| x.demands_attention() || x.hints().is_some_and(|h| h.urgent));
        self.asked_attention.contains(&id) || x_wants
    }

    pub fn kind(&self, id: WindowId) -> Kind {
        let has_parent = self.parent(id).is_some();
        let x11_type = (self.get(id))
            .and_then(|w| w.x11_surface().cloned())
            .and_then(|x11| x11.window_type());
        match x11_type {
            Some(WmWindowType::Dialog) => Kind::Dialog,
            Some(WmWindowType::Utility) => Kind::Utility,
            Some(WmWindowType::Splash) => Kind::Splash,
            Some(WmWindowType::Notification) => Kind::Notification,
            Some(WmWindowType::Toolbar) => Kind::Toolbar,
            Some(
                WmWindowType::Menu
                | WmWindowType::PopupMenu
                | WmWindowType::DropdownMenu
                | WmWindowType::Combo
                | WmWindowType::Tooltip
                | WmWindowType::Dnd,
            ) => Kind::Menu,
            Some(WmWindowType::Normal | WmWindowType::Desktop | WmWindowType::Dock) | None
                if has_parent =>
            {
                Kind::Dialog
            }
            Some(WmWindowType::Normal | WmWindowType::Desktop | WmWindowType::Dock) | None => {
                Kind::Normal
            }
        }
    }

    /// The window an X window is.
    pub fn find_x11(&self, x11: &X11Surface) -> Option<WindowId> {
        (self.by_id.iter())
            .find(|(_, w)| w.x11_surface() == Some(x11))
            .map(|(id, _)| *id)
    }

    /// The window X window is by id.
    pub fn find_x11_window(&self, window: u32) -> Option<WindowId> {
        (self.by_id.iter())
            .find(|(_, w)| w.x11_surface().is_some_and(|x| x.window_id() == window))
            .map(|(id, _)| *id)
    }

    fn remove(&mut self, id: WindowId) -> Option<Window> {
        if self.focused == Some(id) {
            self.focused = None;
        }
        self.fullscreen.remove(&id);
        self.owned.remove(&id);
        self.borders.remove(&id);
        self.workspaces.remove(&id);
        self.shadows.remove(&id);
        self.blurs.remove(&id);
        self.asked_attention.remove(&id);
        self.behind.remove(&id);
        self.decided.remove(&id);
        self.waiting.remove(&id);
        self.animations.remove(&id);
        self.placed.remove(&id);
        self.from_end.remove(&id);
        self.animation_of.remove(&id);
        self.by_id.remove(&id)
    }

    pub fn placed_at(&mut self, id: WindowId, scene: SceneId, rect: Rectangle<i32, Logical>) {
        let before = (self.placed.insert(id, (scene, rect)))
            .filter(|(s, _)| *s == scene)
            .map(|(_, r)| r);
        let was = self.from_end.get(&id).copied().unwrap_or_default();
        let Some(before) = before else {
            self.from_end.remove(&id);
            return;
        };
        let axis = |start: i32, end: i32, new_start: i32, new_end: i32, was: bool| match (
            start != new_start,
            end != new_end,
        ) {
            (true, false) => true,
            (_, true) => false,
            (false, false) => was,
        };
        let x = axis(
            before.loc.x,
            before.loc.x + before.size.w,
            rect.loc.x,
            rect.loc.x + rect.size.w,
            was.0,
        );
        let y = axis(
            before.loc.y,
            before.loc.y + before.size.h,
            rect.loc.y,
            rect.loc.y + rect.size.h,
            was.1,
        );
        self.from_end.insert(id, (x, y));
    }

    pub fn placed_size(&self, id: WindowId) -> Option<Size<i32, Logical>> {
        self.placed.get(&id).map(|(_, rect)| rect.size)
    }

    pub fn drawn_from(
        &self,
        id: WindowId,
        at: Point<i32, Logical>,
        size: Size<i32, Logical>,
    ) -> Point<i32, Logical> {
        let (Some((_, placed)), Some(&(x, y))) = (self.placed.get(&id), self.from_end.get(&id))
        else {
            return at;
        };
        let mut at = at;
        if x {
            at.x += placed.size.w - size.w;
        }
        if y {
            at.y += placed.size.h - size.h;
        }
        at
    }

    pub fn animated_at(&self, id: WindowId, now: Instant) -> Option<Rectangle<i32, Logical>> {
        self.animations.get(&id)?.at(now)
    }

    pub fn set_curve(&mut self, id: Option<WindowId>, setting: Option<Setting>) {
        match id {
            None => self.animation = setting,
            Some(id) => match setting {
                Some(setting) => {
                    self.animation_of.insert(id, setting);
                }
                None => {
                    self.animation_of.remove(&id);
                }
            },
        }
    }

    pub fn forget_animations(&mut self) {
        self.animation = None;
        self.animation_of.clear();
        self.animations.clear();
    }

    /// How window id moves; None: it doesn't.
    pub fn animation_for(&self, id: WindowId) -> Option<Setting> {
        let setting = (self.animation_of.get(&id))
            .or(self.animation.as_ref())?
            .clone();
        setting.moves().then_some(setting)
    }

    pub fn default_animation(&self) -> Option<Setting> {
        self.animation.clone().filter(Setting::moves)
    }

    pub fn animation_ids(&mut self, id: WindowId) -> Option<&mut ClipIds> {
        self.animations.get_mut(&id).map(|a| &mut a.ids)
    }

    pub fn animations_going(&mut self, now: Instant) -> bool {
        let any = !self.animations.is_empty();
        self.animations.retain(|_, a| a.at(now).is_some());
        any
    }

    pub fn animated(&self, now: Instant) -> impl Iterator<Item = WindowId> + '_ {
        (self.animations.iter())
            .filter(move |(_, a)| a.at(now).is_some())
            .map(|(id, _)| *id)
    }

    pub fn get(&self, id: WindowId) -> Option<&Window> {
        self.by_id.get(&id)
    }

    pub fn decided(&self, id: WindowId) -> bool {
        self.decided.contains(&id)
    }

    pub fn wait(&mut self, id: WindowId) {
        self.waiting.insert(id);
    }

    /// It's the window manager's own.
    pub fn own(&mut self, id: WindowId) {
        self.owned.insert(id);
    }

    pub fn is_owned(&self, id: WindowId) -> bool {
        self.owned.contains(&id)
    }

    pub fn border(&self, id: WindowId) -> Option<&Border> {
        self.borders.get(&id)
    }

    pub fn border_mut(&mut self, id: WindowId) -> Option<&mut Border> {
        self.borders.get_mut(&id)
    }

    pub fn shadow_mut(&mut self, id: WindowId) -> Option<&mut Shadow> {
        self.shadows.get_mut(&id)
    }

    pub fn blur_mode(&self, id: WindowId) -> Mode {
        self.blurs.get(&id).copied().unwrap_or_default()
    }

    pub fn behind_mut(&mut self, id: WindowId) -> &mut blur::Behind {
        self.behind.entry(id).or_default()
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    pub fn id_of(surface: &WlSurface) -> Option<WindowId> {
        with_states(surface, |s| s.data_map.get::<WindowId>().copied())
    }

    pub fn ids(&self) -> impl Iterator<Item = WindowId> + '_ {
        self.by_id.keys().copied()
    }

    /// Say which workspace a window is on (None: all).
    pub fn set_workspace(&mut self, id: WindowId, workspace: Option<WorkspaceId>) {
        self.workspaces.insert(id, workspace);
    }

    /// The windows said to be on a workspace, and which (None: all).
    pub fn workspaces(&self) -> impl Iterator<Item = (WindowId, Option<WorkspaceId>)> + '_ {
        self.workspaces.iter().map(|(id, w)| (*id, *w))
    }

    pub fn is_fullscreen(&self, id: WindowId) -> bool {
        self.fullscreen.contains(&id)
    }
}
