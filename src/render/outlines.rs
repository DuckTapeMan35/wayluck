use super::{
    Element,
    shaders::{AsGles, ShaderElement, Shaders},
};
use crate::entities::{SceneId, outlines::Outlines};
use smithay::backend::renderer::{element::Kind, gles::element::PixelShaderElement};
use std::time::Instant;

pub fn elements<R: AsGles>(
    renderer: &mut R,
    outlines: &mut Outlines,
    scene: SceneId,
    now: Instant,
) -> Vec<Element<R>> {
    let ids = outlines.in_scene(scene);
    if ids.is_empty() {
        return Vec::new();
    }
    let Some(program) = Shaders::get(renderer).map(|s| s.border) else {
        return Vec::new();
    };
    let mut elements = Vec::new();
    for id in ids.into_iter().rev() {
        let Some(outline) = outlines.get_mut(id) else {
            continue;
        };
        let Some(new) = outline.to_draw(now) else {
            continue;
        };
        let Some((area, uniforms)) = new.drawn() else {
            continue;
        };
        let shader = match outline.drawn.take() {
            Some((last, shader)) if last == new => shader,
            Some((_, mut shader)) => {
                shader.resize(area, None);
                shader.update_uniforms(uniforms);
                shader
            }
            None => PixelShaderElement::new(
                program.clone(),
                area,
                None,
                1.0,
                uniforms,
                Kind::Unspecified,
            ),
        };
        outline.drawn = Some((new, shader.clone()));
        elements.push(Element::Shader(ShaderElement(shader)));
    }
    elements
}
