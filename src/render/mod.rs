pub mod blur;
pub mod cursor;
pub mod outlines;
pub mod resized;
pub mod rounded;
pub mod shaders;
pub mod shadow;
pub mod text;

use crate::{
    Wayluck,
    entities::{LayerId, WindowId, scenes::Scene},
    layers::{Side, look::Look},
    surfaces::{
        background_effect::{blur_region, surface_blur_region},
        scale::tell_scale,
    },
};
use resized::Resized;
use rounded::{ClipIds, ClippedSurface};
use shaders::{AsGles, ShaderElement, Shaders};
use smithay::{
    backend::renderer::{
        Color32F, ImportAll, ImportMem, Renderer, Texture,
        damage::{Error as DamageError, OutputDamageTracker},
        element::{
            Element as _, Id, Kind,
            memory::MemoryRenderBufferRenderElement,
            solid::SolidColorRenderElement,
            surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
        },
        gles::element::PixelShaderElement,
    },
    desktop::{PopupManager, Window, layer_map_for_output, utils::send_frames_surface_tree},
    output::Output,
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    render_elements,
    utils::{Logical, Physical, Point, Rectangle, Scale, Size},
    wayland::{compositor::with_states, seat::WaylandFocus, shell::wlr_layer::Layer},
};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

pub type Damage = Option<Vec<Rectangle<i32, Physical>>>;

/// The background, where no window is.
pub const CLEAR: [f32; 4] = [0.1, 0.1, 0.12, 1.0];

render_elements! {
    /// Anything wayluck draws: clients' surfaces, and borders.
    pub Element<R> where R: ImportAll + ImportMem + AsGles;
    Surface = WaylandSurfaceRenderElement<R>,
    Clipped = ClippedSurface<R>,
    Shader = ShaderElement,
    Memory = MemoryRenderBufferRenderElement<R>,
    Solid = SolidColorRenderElement,
    Resized = resized::Resized<R>,
    Blur = blur::BlurElement,
}

pub fn render_output<R>(
    state: &mut Wayluck,
    output: &Output,
    renderer: &mut R,
    framebuffer: &mut R::Framebuffer<'_>,
    damage_tracker: &mut OutputDamageTracker,
    age: usize,
) -> Result<Damage, DamageError<R::Error>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let elements = elements(state, output, renderer);
    let result = damage_tracker.render_output(renderer, framebuffer, age, &elements, CLEAR)?;
    Ok(result.damage.cloned())
}

pub fn elements<R>(state: &mut Wayluck, output: &Output, renderer: &mut R) -> Vec<Element<R>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let Some(area) = state.space.output_geometry(output) else {
        return Vec::new();
    };

    let scale = Scale::from(output.current_scale().fractional_scale());

    let mut elements: Vec<Element<R>> = Vec::new();

    let pointer = state.seat.get_pointer().unwrap().current_location();
    let at = pointer - area.loc.to_f64();

    if area.to_f64().contains(pointer) {
        elements.extend(state.cursor.elements(renderer, at, scale));
    }

    if let Some(picker) = state.picker_elements(output, renderer) {
        elements.extend(picker);
        return elements;
    }

    // Wherever the pointer is: it may reach onto this output from another.
    if let Some(icon) = &state.drag_icon {
        elements.extend(icon.elements(renderer, at, scale));
    }

    elements.extend(output_elements(state, output, renderer, scale));
    elements
}

pub fn output_elements<R>(
    state: &mut Wayluck,
    output: &Output,
    renderer: &mut R,
    scale: Scale<f64>,
) -> Vec<Element<R>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let Some(area) = state.space.output_geometry(output) else {
        return Vec::new();
    };
    let frame = Frame {
        scale,
        whole: Rectangle::from_size(area.size.to_physical_precise_round(scale)),
        now: Instant::now(),
    };
    let mut elements = Vec::new();
    let mut blurred = Vec::new();

    // A virtual output's layer surfaces are its template's.
    let layers_from = state.layers_from(output);
    if let Some(from) = &layers_from {
        let above = state.layers(output, Side::Above);
        let looks = &mut state.layers.looks;
        let drawing = (&mut elements, &mut blurred);
        layer_elements(from, renderer, scale, above, looks, drawing);
    }
    elements.extend(x_elements(state, renderer, area.loc, scale));

    if let Some((id, at)) = state.covering(output)
        && let Some(window) = state.windows.get(id)
    {
        elements.extend(window_elements(renderer, window, at, scale, 0, None));
    }

    let shown: Vec<_> = (state.scenes.shown_on(output))
        .map(|scene| scene.windows().rev().collect())
        .unwrap_or_default();
    for (id, at) in shown {
        let drawing = (&mut elements, &mut blurred);
        scene_window_elements(state, renderer, &frame, id, at, drawing);
    }

    let leaving: Vec<_> = (state.scenes.shown_on(output))
        .map(|scene| scene.leaving().rev().collect())
        .unwrap_or_default();
    for id in leaving {
        if let Some(rect) = state.windows.animated_at(id, frame.now) {
            let drawing = (&mut elements, &mut blurred);
            scene_window_elements(state, renderer, &frame, id, rect.loc, drawing);
        }
    }

    if let Some(scene) = state.scenes.shown_on_mut(output) {
        elements.extend(outline_elements(renderer, scene));
    }
    if let Some(scene) = state.scenes.on(output) {
        elements.extend(outlines::elements(
            renderer,
            &mut state.outlines,
            scene,
            frame.now,
        ));
    }

    if let Some(from) = &layers_from {
        let below = state.layers(output, Side::Below);
        let looks = &mut state.layers.looks;
        let drawing = (&mut elements, &mut blurred);
        layer_elements(from, renderer, scale, below, looks, drawing);
    }
    add_blurs(state, renderer, &frame, &mut elements, blurred);
    elements
}

struct Frame {
    scale: Scale<f64>,
    /// The whole output.
    whole: Rectangle<i32, Physical>,
    now: Instant,
}

fn x_elements<R>(
    state: &Wayluck,
    renderer: &mut R,
    corner: Point<i32, Logical>,
    scale: Scale<f64>,
) -> Vec<Element<R>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    // Where they put themselves, the last mapped on top.
    let menus = state.x_menus_shown().rev();
    let docks = state.x_placed.docks().rev();
    (menus.chain(docks))
        .filter_map(|w| Some((w, w.x11_surface()?.last_configure().loc - corner)))
        .flat_map(|(w, at)| window_elements(renderer, w, at, scale, 0, None))
        .collect()
}

fn scene_window_elements<R>(
    state: &mut Wayluck,
    renderer: &mut R,
    frame: &Frame,
    id: WindowId,
    at: Point<i32, Logical>,
    (elements, blurred): (&mut Vec<Element<R>>, &mut Vec<Blurred>),
) where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let Some(window) = state.windows.get(id).cloned() else {
        return;
    };
    let size = window.geometry().size;
    let moving = state.windows.animated_at(id, frame.now);
    let still = Rectangle::new(state.windows.drawn_from(id, at, size), size);
    let content = moving.unwrap_or(still);
    let radius = state.windows.border_mut(id).map_or(0, |b| b.radius);

    let drawn = window_drawn(
        state,
        renderer,
        frame,
        (id, &window),
        content,
        moving.is_some(),
    );
    elements.extend(drawn);
    let blur = state.windows.blur_mode(id);
    if let Some(part) = blur_part(blur, &window, content.size, frame.scale) {
        blurred.push(Blurred {
            at: elements.len(),
            whose: Whose::Window(id),
            rect: content.to_physical_precise_round(frame.scale),
            part,
            radius: radius as f64 * frame.scale.x,
        });
    }
    elements.extend(border_and_shadow(state, renderer, id, content, radius));
}

fn window_drawn<R>(
    state: &mut Wayluck,
    renderer: &mut R,
    frame: &Frame,
    (id, window): (WindowId, &Window),
    content: Rectangle<i32, Logical>,
    moving: bool,
) -> Vec<Element<R>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let size = window.geometry().size;
    let border = state.windows.border_mut(id);
    let radius = border.as_ref().map_or(0, |b| b.radius);
    let ids = border.map(|b| &mut b.clip_ids);
    let drawn = window_elements(renderer, window, content.loc, frame.scale, radius, ids);
    if !moving || size.w <= 0 || size.h <= 0 {
        return drawn;
    }
    let Some(ids) = state.windows.animation_ids(id) else {
        return drawn;
    };
    let origin = content.loc.to_physical_precise_round(frame.scale);
    let by = Scale::from((
        content.size.w as f64 / size.w as f64,
        content.size.h as f64 / size.h as f64,
    ));
    Resized::many(
        drawn,
        (origin, by),
        Point::default(),
        frame.whole,
        frame.scale,
        ids,
    )
}

fn blur_part(
    mode: blur::Mode,
    window: &Window,
    drawn: Size<i32, Logical>,
    scale: Scale<f64>,
) -> Option<blur::Part> {
    match mode {
        blur::Mode::On => Some(blur::Part::Whole),
        blur::Mode::Off => None,
        // Where its client asks, stretched with it.
        blur::Mode::Client => {
            let rects = blur_region(window).filter(|r| !r.is_empty())?;
            let size = window.geometry().size;
            let by = (
                drawn.w as f64 / size.w.max(1) as f64,
                drawn.h as f64 / size.h.max(1) as f64,
            );
            let rects = (rects.into_iter())
                .map(|r| r.to_f64().upscale(by).to_physical(scale).to_i32_round())
                .collect();
            Some(blur::Part::Only(rects))
        }
    }
}

fn border_and_shadow<R>(
    state: &mut Wayluck,
    renderer: &mut R,
    id: WindowId,
    content: Rectangle<i32, Logical>,
    radius: u32,
) -> Vec<Element<R>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let mut elements = Vec::new();
    let mut around = (content, radius);
    if let Some(border) = state.windows.border_mut(id) {
        around = border.outer(content);
        let element = border.element(renderer, content, Point::default());
        elements.extend(element.map(Element::Shader));
    }
    if let Some(shadow) = state.windows.shadow_mut(id) {
        let (around, radius) = around;
        let element = shadow.element(renderer, around, radius, Point::default());
        elements.extend(element.map(Element::Shader));
    }
    elements
}

fn add_blurs<R>(
    state: &mut Wayluck,
    renderer: &mut R,
    frame: &Frame,
    elements: &mut Vec<Element<R>>,
    blurred: Vec<Blurred>,
) where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let strength = state.windows.blur;
    for b in blurred.into_iter().rev() {
        let behind = match &b.whose {
            Whose::Window(id) => state.windows.behind_mut(*id),
            Whose::Layer(id) => match state.layers.looks.get_mut(id) {
                Some(look) => &mut look.behind,
                None => continue,
            },
        };
        let blur = behind.element(
            renderer,
            &elements[b.at..],
            b.rect,
            b.part,
            frame.whole.size,
            b.radius,
            strength,
            frame.scale,
        );
        if let Some(blur) = blur {
            elements.insert(b.at, Element::Blur(blur));
        }
    }
}

pub fn window_elements<R>(
    renderer: &mut R,
    window: &Window,
    at: Point<i32, Logical>,
    scale: Scale<f64>,
    radius: u32,
    ids: Option<&mut ClipIds>,
) -> Vec<Element<R>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let Some(surface) = window.wl_surface() else {
        return Vec::new();
    };
    let geometry = window.geometry();
    let rect = Rectangle::new(at, geometry.size);
    surface_elements(renderer, &surface, geometry.loc, rect, scale, radius, ids)
}

fn surface_elements<R>(
    renderer: &mut R,
    surface: &WlSurface,
    corner: Point<i32, Logical>,
    rect: Rectangle<i32, Logical>,
    scale: Scale<f64>,
    radius: u32,
    mut ids: Option<&mut ClipIds>,
) -> Vec<Element<R>>
where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let drawn_at = (rect.loc - corner).to_physical_precise_round(scale);
    let mut elements = Vec::new();
    for (popup, offset) in PopupManager::popups_for_surface(surface) {
        let popup_at =
            drawn_at + (corner + offset - popup.geometry().loc).to_physical_precise_round(scale);
        let popup: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(
            renderer,
            popup.wl_surface(),
            popup_at,
            scale,
            1.0,
            Kind::Unspecified,
        );
        elements.extend(popup.into_iter().map(Element::Surface));
    }
    let surfaces: Vec<WaylandSurfaceRenderElement<R>> = render_elements_from_surface_tree(
        renderer,
        surface,
        drawn_at,
        scale,
        1.0,
        Kind::Unspecified,
    );
    let Some(shaders) = Shaders::get(renderer).filter(|_| radius > 0) else {
        elements.extend(surfaces.into_iter().map(Element::Surface));
        return elements;
    };
    let rect = rect.to_physical_precise_round(scale);
    let radius = radius as f64 * scale.x;
    // Each surface keeps its id from frame to frame; those gone are dropped.
    let mut old = ids.as_deref_mut().map(std::mem::take).unwrap_or_default();
    let mut kept = ClipIds::new();
    elements.extend(surfaces.into_iter().map(|s| {
        let own = s.id().clone();
        let id = old.remove(&own).unwrap_or_else(Id::new);
        kept.insert(own, id.clone());
        Element::Clipped(ClippedSurface::new(
            s,
            id,
            shaders.clip.clone(),
            scale,
            rect,
            radius,
        ))
    }));
    if let Some(ids) = ids {
        *ids = kept;
    }
    elements
}

fn outline_elements<R: AsGles>(renderer: &mut R, scene: &mut Scene) -> Vec<Element<R>> {
    let drawn: Vec<_> = scene
        .outlines
        .iter()
        .filter_map(|o| Some((*o, o.drawn()?)))
        .collect();
    let Some(program) = Shaders::get(renderer)
        .map(|s| s.border)
        .filter(|_| !drawn.is_empty())
    else {
        scene.drawn_outlines.clear();
        return Vec::new();
    };
    scene.drawn_outlines.truncate(drawn.len());
    let mut elements = Vec::new();
    for (i, (outline, (area, uniforms))) in drawn.into_iter().enumerate() {
        match scene.drawn_outlines.get_mut(i) {
            // As it was last drawn: unchanged, to the damage tracker too.
            Some((last, shader)) if *last == outline => {
                elements.push(shader.clone());
            }
            Some((last, shader)) => {
                shader.resize(area, None);
                shader.update_uniforms(uniforms);
                *last = outline;
                elements.push(shader.clone());
            }
            None => {
                let shader = PixelShaderElement::new(
                    program.clone(),
                    area,
                    None,
                    1.0,
                    uniforms,
                    Kind::Unspecified,
                );
                scene.drawn_outlines.push((outline, shader.clone()));
                elements.push(shader);
            }
        }
    }
    (elements.into_iter().rev())
        .map(|shader| Element::Shader(ShaderElement(shader)))
        .collect()
}

struct Blurred {
    at: usize,
    whose: Whose,
    rect: Rectangle<i32, Physical>,
    part: blur::Part,
    radius: f64,
}

enum Whose {
    Window(WindowId),
    Layer(LayerId),
}

fn layer_elements<R>(
    output: &Output,
    renderer: &mut R,
    scale: Scale<f64>,
    layers: &[Layer],
    looks: &mut HashMap<LayerId, Look>,
    (elements, blurred): (&mut Vec<Element<R>>, &mut Vec<Blurred>),
) where
    R: Renderer + ImportAll + ImportMem + AsGles,
    R::TextureId: Clone + Texture + Send + 'static,
{
    let map = layer_map_for_output(output);
    for &layer in layers {
        // A layer's surfaces come back to front: the last is on top.
        for surface in map.layers_on(layer).rev() {
            let Some(rect) = map.layer_geometry(surface) else {
                continue;
            };
            let surface = surface.wl_surface();
            let Some(id) = LayerId::of(surface) else {
                continue;
            };
            // Blurred behind where the window manager says, or where its
            // client asks (if the window manager leaves that to it).
            let mode = looks.get(&id).map_or(blur::Mode::Client, |l| l.blur);
            let part = match mode {
                blur::Mode::On => Some(blur::Part::Whole),
                blur::Mode::Off => None,
                blur::Mode::Client => {
                    (surface_blur_region(surface, Rectangle::from_size(rect.size)))
                        .filter(|r| !r.is_empty())
                        .map(|rects| {
                            let rects = rects
                                .into_iter()
                                .map(|r| r.to_physical_precise_round(scale));
                            blur::Part::Only(rects.collect())
                        })
                }
            };
            let mut look = match part {
                Some(_) => Some(looks.entry(id).or_default()),
                None => looks.get_mut(&id),
            };
            let radius = look.as_ref().map_or(0, |l| l.radius);
            let ids = look.as_deref_mut().map(|l| &mut l.clip_ids);
            let corner = Point::default();
            elements.extend(surface_elements(
                renderer, surface, corner, rect, scale, radius, ids,
            ));
            if let Some(part) = part {
                blurred.push(Blurred {
                    at: elements.len(),
                    whose: Whose::Layer(id),
                    rect: rect.to_physical_precise_round(scale),
                    part,
                    radius: radius as f64 * scale.x,
                });
            }
            if let Some(shadow) = look.and_then(|l| l.shadow.as_mut()) {
                let at = Point::default();
                let shadow = shadow.element(renderer, rect, radius, at);
                elements.extend(shadow.map(Element::Shader));
            }
        }
    }
}

pub fn frame_done(state: &mut Wayluck, output: &Output) {
    let now = state.start_time.elapsed();
    state.space.refresh();
    // Only to windows on it: those elsewhere are paced by their own output
    for window in state.space.elements() {
        if !state.space.outputs_for_element(window).contains(output) {
            continue;
        }
        if window.toplevel().is_some() {
            window.with_surfaces(|surface, states| tell_scale(surface, states, output));
        }
        window.send_frame(output, now, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    for menu in state.x_placed.menus().chain(state.x_placed.docks()) {
        menu.send_frame(output, now, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    // What the picker shows of windows on no monitor.
    for window in state.picker_windows(output) {
        window.send_frame(output, now, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    let pointer = state.seat.get_pointer().unwrap().current_location();
    if let Some(icon) = state.drag_icon.as_ref().and_then(|i| i.surface())
        && state.monitor_at(pointer) == Some(output)
    {
        with_states(icon, |states| tell_scale(icon, states, output));
        send_frames_surface_tree(icon, output, now, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    let map = layer_map_for_output(output);
    for layer in map.layers() {
        layer.with_surfaces(|surface, states| tell_scale(surface, states, output));
        layer.send_frame(output, now, Some(Duration::ZERO), |_, _| {
            Some(output.clone())
        });
    }
    drop(map);
    state.popups.cleanup();
    let now = Instant::now();
    if state.windows.animations_going(now) | state.outlines.animations_going(now) {
        state.queue_redraw();
    }

    let animations = &state.windows.animations;
    (state.scenes).take_out_gone(|id| animations.contains_key(&id));
}

pub struct Border {
    width: i32,
    /// Top, right, bottom, left: 0xAARRGGBB.
    colors: [u32; 4],
    shader: Option<PixelShaderElement>,
    pub radius: u32,
    pub clip_ids: ClipIds,
    changed: bool,
}

impl Border {
    /// width pixels wide; colours 0xAARRGGBB, top, right, bottom, left.
    pub fn new(width: u32, colors: [u32; 4], radius: u32) -> Self {
        Self {
            width: width as i32,
            colors,
            shader: None,
            radius,
            clip_ids: ClipIds::new(),
            changed: true,
        }
    }

    pub fn set(&mut self, width: u32, colors: [u32; 4], radius: u32) {
        if self.radius != radius {
            // Its surfaces are new to the damage tracker: drawn again whole.
            self.clip_ids.clear();
        }
        if self.width != width as i32 || self.colors != colors || self.radius != radius {
            self.width = width as i32;
            self.colors = colors;
            self.radius = radius;
            self.changed = true;
        }
    }

    pub fn outer(&self, content: Rectangle<i32, Logical>) -> (Rectangle<i32, Logical>, u32) {
        let w = self.width.max(0);
        let radius = if self.radius > 0 {
            self.radius + w as u32
        } else {
            0
        };
        let size = (content.size.w + 2 * w, content.size.h + 2 * w);
        (
            Rectangle::new(content.loc - Point::from((w, w)), size.into()),
            radius,
        )
    }

    pub fn width(&self) -> u32 {
        self.width.max(0) as u32
    }

    fn element<R: AsGles>(
        &mut self,
        renderer: &mut R,
        content: Rectangle<i32, Logical>,
        origin: Point<i32, Logical>,
    ) -> Option<ShaderElement> {
        if self.width <= 0 {
            return None;
        }
        let content = Rectangle::new(content.loc - origin, content.size);
        let area = rounded::border_area(content, self.width);
        let uniforms = rounded::border_uniforms(
            self.radius as f32,
            self.width as f32,
            self.colors.map(|c| argb(c).components()),
        );
        match &mut self.shader {
            Some(shader) => {
                shader.resize(area, None);
                if self.changed {
                    shader.update_uniforms(uniforms);
                }
            }
            None => {
                let program = Shaders::get(renderer)?.border;
                let shader =
                    PixelShaderElement::new(program, area, None, 1.0, uniforms, Kind::Unspecified);
                self.shader = Some(shader);
            }
        }
        self.changed = false;
        self.shader.clone().map(ShaderElement)
    }
}

/// 0xAARRGGBB as smithay's colour: components 0 to 1, premultiplied.
pub fn argb(c: u32) -> Color32F {
    let part = |shift: u32| ((c >> shift) & 0xff) as f32 / 255.0;
    let a = part(24);
    Color32F::new(part(16) * a, part(8) * a, part(0) * a, a)
}
