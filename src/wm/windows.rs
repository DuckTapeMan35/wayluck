use super::{
    protocol::wayluck_wm_window_v1::{self, WayluckWmWindowV1},
    scene_of,
    transaction::{add, curve_setting, mode_of, spec, spring},
    workspaces::workspace_of,
};
use crate::{
    Wayluck,
    entities::{OutputId, WindowId, WorkspaceId},
    windows::{self, Change, Kind, WindowChange},
};
use smithay::{
    output::Output,
    reexports::{
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, Resource, WEnum, backend::ClientId,
        },
        x11rb::properties::AspectRatio,
    },
    utils::Rectangle,
    wayland::{compositor::with_states, seat::WaylandFocus, shell::xdg::SurfaceCachedState},
};
use std::cell::{Cell, RefCell};

#[derive(Clone)]
pub enum FullscreenRequest {
    On(Option<Output>),
    Off,
}

#[derive(Default)]
struct EarlyFullscreen(RefCell<Option<FullscreenRequest>>);

#[derive(Default)]
struct SentHints(Cell<Option<[i32; 4]>>);

#[derive(Default)]
struct SentKind(Cell<Option<Kind>>);

#[derive(Default)]
struct SentWants(Cell<Option<u32>>);

#[derive(Default)]
struct SentAttention(Cell<Option<bool>>);

impl Wayluck {
    pub fn wm_window_added(&mut self, id: WindowId) {
        if self.wm.windows.contains_key(&id) {
            return;
        }
        let Some((manager, client)) = self.wm.manager_and_client() else {
            return;
        };
        let Ok(resource) = client.create_resource::<WayluckWmWindowV1, WindowId, Wayluck>(
            &self.display_handle,
            manager.version(),
            id,
        ) else {
            return;
        };
        manager.window(&resource, id.into());
        self.wm.windows.insert(id, resource);

        self.wm_window_title(id);
        self.wm_window_app_id(id);
        self.wm_window_parent(id);
        self.wm_window_kind(id);
        self.wm_size_hints(id);
        self.wm_window_hints(id);
        self.wm_window_attention(id);
        let toplevel = self.windows.get(id).and_then(|w| w.toplevel());
        let early = toplevel.and_then(|t| {
            with_states(t.wl_surface(), |s| {
                s.data_map.get::<EarlyFullscreen>()?.0.borrow().clone()
            })
        });
        if let Some(request @ FullscreenRequest::On(_)) = early {
            self.wm_fullscreen_request(id, request);
        }
        // Even if its client set up nothing: the window manager hears it's all there is.
        self.wm_told(id);
    }

    fn wm_told(&self, id: WindowId) {
        let mut told = self.wm.told.borrow_mut();
        if !told.contains(&id) {
            told.push(id);
        }
    }

    pub fn wm_windows_done(&self) {
        for id in self.wm.told.take() {
            if let Some(resource) = self.wm.windows.get(&id) {
                resource.done();
            }
        }
    }

    pub fn wm_window_attention(&self, id: WindowId) {
        let Some(resource) = self.wm.windows.get(&id) else {
            return;
        };
        let Some(surface) = self.windows.get(id).and_then(|w| w.wl_surface()) else {
            return;
        };
        let on = self.windows.wants_attention(id);
        with_states(&surface, |s| {
            s.data_map.insert_if_missing(SentAttention::default);
            let sent = &s.data_map.get::<SentAttention>().unwrap().0;
            if sent.replace(Some(on)) != Some(on) {
                resource.attention(on.into());
                self.wm_told(id);
            }
        });
    }

    pub fn attention_seen(&mut self, id: WindowId) {
        self.windows.asked_attention.remove(&id);
        let x11 = self.windows.get(id).and_then(|w| w.x11_surface().cloned());
        if let Some(x11) = x11.filter(|x| x.demands_attention())
            && let Err(e) = x11.set_demands_attention(false)
        {
            tracing::debug!("X: can't tell window {}: {e}", x11.window_id());
        }
        self.wm_window_attention(id);
    }

    pub fn wm_activate_request(&self, id: WindowId) {
        if let Some(resource) = self.wm.windows.get(&id) {
            resource.activate_request();
        }
    }

    pub fn wm_workspace_request(&self, id: WindowId, workspace: Option<WorkspaceId>) {
        let Some(resource) = self.wm.windows.get(&id) else {
            return;
        };
        let workspace = match workspace {
            Some(workspace) => match self.workspaces.object(workspace) {
                Some(object) => Some(object),
                None => return,
            },
            None => None,
        };
        resource.workspace_request(workspace);
    }

    pub fn wm_window_hints(&self, id: WindowId) {
        let Some(resource) = self.wm.windows.get(&id) else {
            return;
        };
        let Some(window) = self.windows.get(id) else {
            return;
        };
        let Some(surface) = window.wl_surface() else {
            return;
        };
        // Only X clients ask these (Wayland has no way to).
        let mut hints = wayluck_wm_window_v1::Hint::empty();
        if let Some(x11) = window.x11_surface() {
            if x11.is_above() || x11.is_sticky() {
                hints |= wayluck_wm_window_v1::Hint::Above;
            }
            let aspect = x11.size_hints().and_then(|h| h.aspect);
            let fixed = |(min, max): (AspectRatio, AspectRatio)| {
                (min.numerator, min.denominator) == (max.numerator, max.denominator)
                    && min.denominator > 0
            };
            if aspect.is_some_and(fixed) {
                hints |= wayluck_wm_window_v1::Hint::Aspect;
            }
        }
        with_states(&surface, |s| {
            s.data_map.insert_if_missing(SentWants::default);
            let sent = &s.data_map.get::<SentWants>().unwrap().0;
            if sent.replace(Some(hints.bits())) != Some(hints.bits()) {
                resource.hints(hints);
                self.wm_told(id);
            }
        });
    }

    pub fn wm_window_parent(&self, id: WindowId) {
        let Some(resource) = self.wm.windows.get(&id) else {
            return;
        };
        let parent = (self.windows.parent(id)).and_then(|parent| self.wm.windows.get(&parent));
        resource.parent(parent);
        self.wm_told(id);
        // With a parent, a window may be a dialog now.
        self.wm_window_kind(id);
    }

    pub fn wm_window_kind(&self, id: WindowId) {
        let Some(resource) = self.wm.windows.get(&id) else {
            return;
        };
        let Some(surface) = self.windows.get(id).and_then(|w| w.wl_surface()) else {
            return;
        };
        let kind = self.windows.kind(id);
        with_states(&surface, |s| {
            s.data_map.insert_if_missing(SentKind::default);
            let sent = &s.data_map.get::<SentKind>().unwrap().0;
            if sent.replace(Some(kind)) != Some(kind) {
                use wayluck_wm_window_v1::Kind as K;
                resource.kind(match kind {
                    Kind::Normal => K::Normal,
                    Kind::Dialog => K::Dialog,
                    Kind::Utility => K::Utility,
                    Kind::Splash => K::Splash,
                    Kind::Notification => K::Notification,
                    Kind::Menu => K::Menu,
                    Kind::Toolbar => K::Toolbar,
                });
                self.wm_told(id);
            }
        });
    }

    pub fn wm_size_hints(&self, id: WindowId) {
        let Some(resource) = self.wm.windows.get(&id) else {
            return;
        };
        let Some(window) = self.windows.get(id) else {
            return;
        };
        let Some(surface) = window.wl_surface() else {
            return;
        };
        // An X window's are its WM_NORMAL_HINTS; a Wayland window's come
        // with a commit.
        let (min, max) = match window.x11_surface() {
            Some(x11) => (
                x11.min_size().unwrap_or_default(),
                x11.max_size().unwrap_or_default(),
            ),
            None => with_states(&surface, |s| {
                let limits = *s.cached_state.get::<SurfaceCachedState>().current();
                (limits.min_size, limits.max_size)
            }),
        };
        let hints = [min.w, min.h, max.w, max.h];
        with_states(&surface, |s| {
            s.data_map.insert_if_missing(SentHints::default);
            let sent = &s.data_map.get::<SentHints>().unwrap().0;
            if sent.replace(Some(hints)) != Some(hints) {
                resource.size_hints(hints[0], hints[1], hints[2], hints[3]);
                self.wm_told(id);
            }
        });
    }

    pub fn wm_window_title(&mut self, id: WindowId) {
        if let Some((resource, (Some(title), _))) = self.wm_window_names(id) {
            resource.title(title);
            self.wm_told(id);
        }
    }

    pub fn wm_window_app_id(&mut self, id: WindowId) {
        if let Some((resource, (_, Some(app_id)))) = self.wm_window_names(id) {
            resource.app_id(app_id);
            self.wm_told(id);
        }
    }

    fn wm_window_names(&self, id: WindowId) -> Option<(&WayluckWmWindowV1, windows::Names)> {
        let resource = self.wm.windows.get(&id)?;
        Some((resource, windows::names(self.windows.get(id)?)))
    }

    pub fn wm_focus_request(&self, id: WindowId) {
        if let Some(resource) = self.wm.windows.get(&id) {
            resource.focus_request();
        }
    }

    pub fn close_window(&self, id: WindowId) {
        let Some(window) = self.windows.get(id) else {
            return;
        };
        if let Some(t) = window.toplevel() {
            t.send_close();
        } else if let Some(x11) = window.x11_surface()
            && let Err(e) = x11.close()
        {
            tracing::debug!("X: can't close window {}: {e}", x11.window_id());
        }
    }

    pub fn wm_fullscreen_request(&self, id: WindowId, request: FullscreenRequest) -> bool {
        let Some(resource) = self.wm.windows.get(&id) else {
            let toplevel = self.windows.get(id).and_then(|w| w.toplevel());
            let (Some(toplevel), Some(_)) = (toplevel, &self.wm.manager) else {
                return false;
            };
            with_states(toplevel.wl_surface(), |s| {
                s.data_map.insert_if_missing(EarlyFullscreen::default);
                let early = s.data_map.get::<EarlyFullscreen>().unwrap();
                early.0.replace(Some(request));
            });
            return true;
        };
        match request {
            FullscreenRequest::On(output) => {
                let on = output.and_then(|o| self.wm.outputs.get(&OutputId::of(&o)?));
                resource.fullscreen_request(on);
            }
            FullscreenRequest::Off => resource.unfullscreen_request(),
        }
        self.wm_told(id);
        true
    }

    pub fn wm_window_closed(&mut self, id: WindowId) {
        if let Some(resource) = self.wm.windows.remove(&id) {
            resource.destroyed();
        }
    }
}

impl Dispatch<WayluckWmWindowV1, WindowId> for Wayluck {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &WayluckWmWindowV1,
        request: wayluck_wm_window_v1::Request,
        id: &WindowId,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        use wayluck_wm_window_v1::Request;
        let id = *id;
        let (transaction, change) = match request {
            Request::Destroy => return,
            Request::Place {
                transaction,
                scene,
                x,
                y,
                width,
                height,
            } => {
                let rect = Rectangle::new((x, y).into(), (width, height).into());
                (transaction, WindowChange::Place(scene_of(&scene), rect))
            }
            Request::Hide { transaction } => (transaction, WindowChange::Hide),
            Request::Close { transaction } => (transaction, WindowChange::Close),
            Request::Border {
                transaction,
                width,
                top,
                right,
                bottom,
                left,
                radius,
            } => {
                let colors = [top, right, bottom, left];
                (transaction, WindowChange::Border(width, colors, radius))
            }
            Request::Shadow {
                transaction,
                blur,
                spread,
                x,
                y,
                color,
            } => (
                transaction,
                WindowChange::Shadow(spec(blur, spread, x, y, color)),
            ),
            Request::Blur { transaction, blur } => (transaction, WindowChange::Blur(mode_of(blur))),
            Request::Tiled { transaction, edges } => {
                let edges = match edges {
                    WEnum::Value(e) => e.bits(),
                    WEnum::Unknown(bits) => bits,
                };
                (transaction, WindowChange::Tiled(edges))
            }
            Request::Fullscreen {
                transaction,
                fullscreen,
            } => (transaction, WindowChange::Fullscreen(fullscreen != 0)),
            Request::Workspace {
                transaction,
                workspace,
            } => {
                let workspace = workspace.as_ref().map(workspace_of);
                (transaction, WindowChange::Workspace(workspace))
            }
            Request::Curve {
                transaction,
                duration,
                curve,
            } => {
                let Some(setting) = curve_setting(&transaction, duration, &curve) else {
                    return;
                };
                (transaction, WindowChange::Animation(Some(setting)))
            }
            Request::Spring {
                transaction,
                stiffness,
                damping,
            } => {
                let Some(setting) = spring(&transaction, stiffness, damping) else {
                    return;
                };
                (transaction, WindowChange::Animation(Some(setting)))
            }
            Request::DefaultAnimation { transaction } => {
                (transaction, WindowChange::Animation(None))
            }
            Request::Instant { transaction } => (transaction, WindowChange::Instant),
            Request::StartFrom {
                transaction,
                x,
                y,
                width,
                height,
            } => {
                let from = Rectangle::new((x, y).into(), (width, height).into());
                (transaction, WindowChange::StartFrom(from))
            }
            Request::LeaveTo {
                transaction,
                x,
                y,
                width,
                height,
                above,
            } => {
                let to = Rectangle::new((x, y).into(), (width, height).into());
                (transaction, WindowChange::LeaveTo(to, above != 0))
            }
        };
        add(&transaction, Change::Window(id, change));
    }

    fn destroyed(
        state: &mut Self,
        _client: ClientId,
        _resource: &WayluckWmWindowV1,
        id: &WindowId,
    ) {
        state.wm.windows.remove(id);
    }
}
