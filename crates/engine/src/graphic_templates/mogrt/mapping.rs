//! Convert fully resolved AEP layers to editable project graphics. No sidecars.
use super::{DefaultValue, GraphicsTemplate, NativeGraphic, Role, TICKS_PER_SECOND, Template, Tick};
use craft_mogrt::composition::{Channel, Composition, Content, Layer};
use filmcraft_geom::Vec2;
use filmcraft_project::{
    EffectInstance, Param, ParamValue as V, graphic,
    gtemplate::{ControlKind, TemplateControl, ensure_uids, layer_uid},
};

fn set(layer: &mut EffectInstance, key: &str, value: V) {
    layer.params.insert(key.into(), Param::new(value));
}

fn build(input: Layer, timescale: u32, duration: Tick) -> Option<EffectInstance> {
    let pos = Vec2::new(input.position[0], input.position[1]);
    let mut l = match input.content {
        Content::Text { value, face, size, fill, shadow } => {
            let mut l = graphic::new_text_layer(&value, pos, size);
            set(&mut l, "font", V::Text(face));
            set(&mut l, "align", V::Choice(1));
            set(&mut l, "fill_color", V::Color(fill));
            if let Some(s) = shadow {
                set(&mut l, "shadow", V::Bool(true));
                set(&mut l, "shadow_only", V::Bool(s.only));
                set(&mut l, "shadow_color", V::Color(s.color));
                set(&mut l, "shadow_opacity", V::Float(s.opacity));
                set(&mut l, "shadow_angle", V::Float(s.direction));
                set(&mut l, "shadow_distance", V::Float(s.distance));
                set(&mut l, "shadow_blur", V::Float(s.softness));
            }
            l
        }
        Content::Rectangle { size: [w, h], fill, stroke, width } => {
            let mut l = graphic::new_shape_layer(0, pos, Vec2::new(w, h), Vec::new());
            set(&mut l, "fill_color", V::Color(fill));
            set(&mut l, "stroke", V::Bool(width > 0.));
            set(&mut l, "stroke_color", V::Color(stroke));
            set(&mut l, "stroke_width", V::Float(width));
            set(&mut l, "stroke_type", V::Choice(1));
            l
        }
        _ => return None,
    };
    set(&mut l, "rotation", V::Float(input.rotation));
    set(&mut l, "opacity", V::Float(input.opacity));
    let mut scale = Param::new(V::Float(input.scale));
    for (units, v) in input.keys {
        let ticks = (i128::from(units) * i128::from(TICKS_PER_SECOND)).checked_div(i128::from(timescale))?;
        let t = Tick(i64::try_from(ticks).ok()?);
        if t < Tick::ZERO || t > duration {
            return None;
        }
        scale.put_keyframe(t, V::Float(v));
    }
    l.params.insert("scale".into(), scale);
    Some(l)
}

pub(super) fn resolve(source: &Template, comp: Composition, id: &str, duration: Tick, canvas: [u32; 2]) -> Option<NativeGraphic> {
    let mut layers = Vec::new();
    let mut ids = Vec::new();
    for layer in comp.layers.into_iter().rev() {
        ids.push(layer.id);
        layers.push(build(layer, comp.timescale, duration)?);
    }
    ensure_uids(&mut layers);
    let mut controls = Vec::new();
    for item in &source.items {
        let Role::Editable { default, .. } = &item.role else { continue };
        let target = comp.controls.get(&item.id)?;
        let l = layers.get_mut(ids.iter().position(|v| *v == target.layer)?)?;
        let (param, kind, value) = match (target.channel, default) {
            (Channel::Text, DefaultValue::Text(t)) => ("text", ControlKind::Text, V::Text(t.clone())),
            (Channel::Color, DefaultValue::Rgba(c)) => ("shadow_color", ControlKind::Color, V::Color(c.map(|v| v as f32))),
            (Channel::Only, DefaultValue::Checkbox(b)) => ("shadow_only", ControlKind::Checkbox, V::Bool(*b)),
            (Channel::Opacity, DefaultValue::Slider { value, .. }) => ("shadow_opacity", ControlKind::Slider, V::Float(*value)),
            _ => return None,
        };
        set(l, param, value);
        let (min, max) = match default {
            DefaultValue::Slider { min, max, .. } => (*min, *max),
            _ => (None, None),
        };
        controls.push(TemplateControl { id: item.id.clone(), name: item.label.clone(), kind, layer: layer_uid(l), param: param.into(), min, max });
    }
    let template = GraphicsTemplate { id: id.into(), name: source.name.clone(), canvas, duration, layers, controls, ..Default::default() };
    template.validate().ok()?;
    Some(NativeGraphic { template, warnings: vec!["Converted to native layers. Fonts, styling and layout may differ.".into()] })
}
