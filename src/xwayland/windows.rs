use crate::{Wayluck, entities::WindowId, wm::FullscreenRequest};
use smithay::{
    desktop::{Window, space::SpaceElement},
    output::Output,
    utils::{Logical, Point, Rectangle},
    xwayland::{X11Surface, xwm::WmWindowProperty},
};
use std::sync::Mutex;

#[derive(Default)]
struct AskedFullscreen(Mutex<bool>);

pub(super) fn associated(state: &mut Wayluck, window: &X11Surface) {
    let covered = covered_monitor(state, window);
    let managed = (!window.is_override_redirect() || covered.is_some()) && window.is_mapped();
    if !managed || state.windows.find_x11(window).is_some() {
        return;
    }
    // A dock is no window, but placed where it says, like a bar.
    if super::docks::is_dock(window) {
        return super::docks::mapped(state, window.clone());
    }
    let id = WindowId::spawn(state, Window::new_x11_window(window.clone()));
    tracing::info!(
        "X: window {} is {id} ({:?})",
        window.window_id(),
        window.title()
    );
    // Clients listing windows hear of it.
    state.list_window(id);
    // The window manager too, with everything its client set up first
    // (names, parent, size limits; fullscreen, if it asked already).
    state.wm_window_added(id);
    // Asked by message since it was mapped, or else set in _NET_WM_STATE
    // before (as EWMH allows; smithay reads it at the map request).
    let asked = (window.user_data().get::<AskedFullscreen>()).map(|a| *a.0.lock().unwrap());
    let fullscreen = window.is_fullscreen() || covered.is_some();
    if let Some(on) = asked.or(fullscreen.then_some(true)) {
        state.wm_fullscreen_request(id, request(on, covered));
    }
}

fn request(on: bool, output: Option<Output>) -> FullscreenRequest {
    if on {
        FullscreenRequest::On(output)
    } else {
        FullscreenRequest::Off
    }
}

pub(super) fn covered_monitor(state: &Wayluck, window: &X11Surface) -> Option<Output> {
    let rect = window.last_configure();
    // Covering several, the one at its top left: it's drawn from there.
    (state.space.outputs())
        .filter_map(|o| Some((o, state.space.output_geometry(o)?)))
        .filter(|(_, monitor)| rect.contains_rect(*monitor))
        .min_by_key(|(_, monitor)| monitor.loc.x - rect.loc.x + monitor.loc.y - rect.loc.y)
        .map(|(o, _)| o.clone())
}

impl Wayluck {
    pub fn covering(&self, output: &Output) -> Option<(WindowId, Point<i32, Logical>)> {
        if self.is_virtual(output) {
            return None;
        }
        let area = self.space.output_geometry(output)?;
        (self.scenes.shown.iter())
            .filter(|(o, _)| o != output)
            .filter_map(|(o, id)| Some((self.space.output_geometry(o)?.loc, self.scenes.get(*id)?)))
            .flat_map(|(corner, scene)| scene.windows().map(move |(id, at)| (id, corner + at)))
            .find(|&(id, at)| self.windows.is_fullscreen(id) && self.covers(id, at, area))
            .map(|(id, at)| (id, at - area.loc))
    }

    fn covers(&self, id: WindowId, at: Point<i32, Logical>, area: Rectangle<i32, Logical>) -> bool {
        // Only these keep a size of their own when fullscreen.
        (self.windows.get(id).and_then(|w| w.x11_surface()))
            .filter(|x11| x11.is_override_redirect())
            .is_some_and(|x11| Rectangle::new(at, x11.last_configure().size).contains_rect(area))
    }

    pub fn shown_under(&self, at: Point<f64, Logical>) -> Option<(&Window, Point<i32, Logical>)> {
        let output = self.space.output_under(at).next()?;
        let corner = self.space.output_geometry(output)?.loc;
        let scene = self.scenes.shown_on(output);
        let on_it = scene.into_iter().flat_map(|s| s.windows().rev());
        (self.covering(output).into_iter().chain(on_it)).find_map(|(id, place)| {
            let window = self.windows.get(id)?;
            let origin = corner + place - window.geometry().loc;
            window
                .is_in_input_region(&(at - origin.to_f64()))
                .then_some((window, origin))
        })
    }
}

pub(super) fn map_request(window: &X11Surface) {
    if let Err(e) = window.set_mapped(true) {
        tracing::warn!("X: can't show window {}: {e}", window.window_id());
    }
}

pub(super) fn unmapped(state: &mut Wayluck, window: &X11Surface) {
    if let Some(id) = state.windows.find_x11(window) {
        tracing::info!("X: window {} ({id}) hidden", window.window_id());
        id.despawn(state);
    }
    if !window.is_override_redirect() {
        let _ = window.set_mapped(false);
    }
}

pub(super) fn destroyed(state: &mut Wayluck, window: &X11Surface) {
    if let Some(id) = state.windows.find_x11(window) {
        tracing::info!("X: window {} ({id}) gone", window.window_id());
        id.despawn(state);
    }
}

pub(super) fn configure_request(
    state: &mut Wayluck,
    window: &X11Surface,
    (x, y): (Option<i32>, Option<i32>),
    (w, h): (Option<u32>, Option<u32>),
) {
    tracing::debug!(
        "X: window {} asks for {x:?},{y:?} {w:?}x{h:?}",
        window.window_id()
    );
    let id = state.windows.find_x11(window);
    let placed = id.is_some_and(|id| state.wm.manager.is_some() && state.windows.decided(id));
    let mut rect = window.last_configure();
    if !placed {
        rect.size.w = w.map_or(rect.size.w, |w| w as i32);
        rect.size.h = h.map_or(rect.size.h, |h| h as i32);
    }
    if id.is_none() {
        rect.loc.x = x.unwrap_or(rect.loc.x);
        rect.loc.y = y.unwrap_or(rect.loc.y);
    }
    if let Err(e) = window.configure(rect) {
        tracing::debug!("X: can't configure window {}: {e}", window.window_id());
    }
}

pub(super) fn property_changed(
    state: &mut Wayluck,
    window: &X11Surface,
    property: WmWindowProperty,
) {
    let Some(id) = state.windows.find_x11(window) else {
        return;
    };
    match property {
        WmWindowProperty::Title => {
            state.wm_window_title(id);
            state.list_names_changed(id);
        }
        WmWindowProperty::Class => {
            state.wm_window_app_id(id);
            state.list_names_changed(id);
        }
        WmWindowProperty::TransientFor => state.wm_window_parent(id),
        // Urgency is in WM_HINTS.
        WmWindowProperty::Hints => state.wm_window_attention(id),
        WmWindowProperty::NormalHints => {
            state.wm_size_hints(id);
            state.wm_window_hints(id);
        }
        WmWindowProperty::WindowType => state.wm_window_kind(id),
        _ => {}
    }
}

pub(super) fn demands_attention(state: &mut Wayluck, window: &X11Surface, on: bool) {
    if let Err(e) = window.set_demands_attention(on) {
        tracing::debug!("X: can't tell window {}: {e}", window.window_id());
    }
    if let Some(id) = state.windows.find_x11(window) {
        state.wm_window_attention(id);
    }
}

pub(super) fn activate_request(state: &mut Wayluck, window: &X11Surface) {
    if let Some(id) = state.windows.find_x11(window) {
        state.wm_activate_request(id);
    }
}

pub(super) fn fullscreen_request(state: &mut Wayluck, window: &X11Surface, on: bool) {
    match state.windows.find_x11(window) {
        Some(id) => {
            state.wm_fullscreen_request(id, request(on, None));
        }
        None => {
            let asked = window.user_data();
            asked.insert_if_missing_threadsafe(AskedFullscreen::default);
            *asked.get::<AskedFullscreen>().unwrap().0.lock().unwrap() = on;
        }
    }
}
