//! Convert fully resolved AEP layers to editable project graphics. No sidecars.
mod corners;
mod drivers;
mod handoff;
pub(super) use handoff::Handoff;
mod nested;
mod switch_bindings;
pub(super) use switch_bindings::bind_switches;
pub(super) mod motion;
mod spaces;
#[cfg(test)]
mod tests;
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

pub(super) fn measure_text(text: &str, face: &str, size: f64, align: u32) -> Option<[f64; 4]> {
    let mut l = graphic::new_text_layer(text, Vec2::new(0., 0.), size);
    set(&mut l, "font", V::Text(face.into()));
    set(&mut l, "align", V::Choice(align));
    let spec = graphic::eval_layer(&l, Tick::ZERO, (1, 1))?;
    let [x, y, r, b] = filmcraft_render::graphic_clip::text_ink_bounds(&spec)?;
    Some([x, y, r - x, b - y])
}

fn apply_shadow(l: &mut EffectInstance, s: craft_mogrt::composition::Shadow, estimated_shadow: bool, clock: (u64, u64), duration: Tick) -> Option<()> {
    if estimated_shadow {
        set(l, "fc_shadow_preview", V::Bool(true));
    }
    set(l, "shadow", V::Bool(true));
    set(l, "shadow_only", V::Bool(s.only));
    set(l, "shadow_color", V::Color(s.color));
    set(l, "shadow_opacity", V::Float(s.opacity));
    set(l, "shadow_angle", V::Float(s.direction));
    set(l, "shadow_distance", V::Float(s.distance));
    set(l, "shadow_blur", V::Float(s.softness));
    for (name, track) in ["shadow_opacity", "shadow_angle", "shadow_distance", "shadow_blur"].into_iter().zip(s.motion) {
        animate(l.params.get_mut(name)?, clock, duration, track.into_iter().map(|(t, v)| (t, V::Float(v))))?;
    }
    Some(())
}

fn apply_grid_shear(l: &mut EffectInstance, shear_keys: Vec<(i32, f64)>, clock: (u64, u64), duration: Tick) -> Option<()> {
    if let Some(&(_, first)) = shear_keys.first() {
        set(l, "fc_grid_shear", V::Float(first));
        animate(l.params.get_mut("fc_grid_shear")?, clock, duration, shear_keys.into_iter().map(|(t, v)| (t, V::Float(v))))?;
    }
    Some(())
}

fn build(mut input: Layer, clock: (u64, u64), duration: Tick) -> Option<EffectInstance> {
    let style = input.style_ramp().map(|(stops, settings)| (stops.to_vec(), settings));
    let conditions = input.visibility_conditions().to_vec();
    let characters = input.character_tracks().to_vec();
    let radial_shadow = input.radial_shadow();
    let explicit_render = !input.omitted_channels().contains(&"radial_render_estimated");
    let inner = input.estimated_inner_masks();
    let rebased = input.omitted_channels().contains(&"matte_rebase_estimated");
    let divisor = input.radial_divisor();
    let mut layer_shadow = input.take_vector_shadow();
    let estimated_shadow = input.omitted_channels().iter().any(|s| matches!(*s, "style_shadow_projected" | "shadow_stack_projected"));
    let overlay = input.vector_overlay();
    let encoded = !input.omitted_channels().contains(&"vector_linear_blend");
    let response = input.width_response();
    let glow = input.glow();
    let glow_add = input.omitted_channels().contains(&"glow_add_over_source");
    let glow_alpha = input.omitted_channels().contains(&"glow_use_alpha");
    let unknown_palette = input.omitted_channels().contains(&"glow_unknown_palette");
    let glow_end = input.glow_end();
    let ramp = input.solid_ramp();
    let radial = input.solid_radial();
    let grid = input.grid();
    let blend = input.vector_blend();
    let outline = input.omitted_channels().contains(&"vector_plate");
    let base_geometry = input.omitted_channels().contains(&"vector_base_geometry");
    let window = input.visible_time_range();
    let width = input.horizontal_scale();
    let shear_keys = input.grid_shear_keys().to_vec();
    let width_keys = input.horizontal_keys().to_vec();
    let pos = Vec2::new(input.position[0], input.position[1]);
    let mut l = match input.content {
        Content::Text { value, face, size, fill, shadow } => {
            let mut l = graphic::new_text_layer(&value, pos, size);
            if let Some(curve) = response {
                set(&mut l, "fc_width_source", V::Text(value));
                set(&mut l, "fc_width_curve", V::Text(serde_json::to_string(&curve).ok()?));
            }
            set(&mut l, "font", V::Text(face));
            set(&mut l, "align", V::Choice(input.alignment));
            set(&mut l, "fill_color", V::Color(fill));
            layer_shadow = shadow;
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
    for (id, required) in conditions {
        set(&mut l, &format!("fc_requires_{id}"), V::Bool(required));
    }
    mark_rebased(&mut l, rebased, inner);
    if let Some((color, [x, y], opacity, softness, only, distance, influence)) = radial_shadow {
        set(&mut l, "fc_radial_enabled", V::Bool(explicit_render));
        set(&mut l, "fc_radial_color", V::Color(color));
        set(&mut l, "fc_radial_divisor", V::Float(divisor.unwrap_or(1.)));
        set(&mut l, "fc_radial_light", V::Vec2(Vec2::new(x, y)));
        set(&mut l, "fc_radial_opacity", V::Float(opacity));
        set(&mut l, "fc_radial_softness", V::Float(softness));
        set(&mut l, "fc_radial_only", V::Bool(only));
        set(&mut l, "fc_radial_distance", V::Float(distance));
        set(&mut l, "fc_radial_influence", V::Float(influence));
    }
    if let Some(s) = layer_shadow {
        apply_shadow(&mut l, s, estimated_shadow, clock, duration)?;
    }
    for (i, tracks) in characters.into_iter().enumerate() {
        for (j, track) in tracks.into_iter().enumerate() {
            let Some((_, v)) = track.first() else { continue };
            let mut param = Param::new(V::Float(*v));
            if track.len() > 1 {
                animate(&mut param, clock, duration, track.into_iter().map(|(t, x)| (t, V::Float(x))))?;
            }
            l.params.insert(format!("fc_char_{i}_{j}"), param);
        }
    }
    if let Some((stops, [angle, scale, opacity, mode, x, y, kind])) = style {
        set(&mut l, "fc_gradient_style", V::Text(serde_json::to_string(&(stops, [angle, scale, mode, x, y, kind])).ok()?));
        set(&mut l, "fc_gradient_amount", V::Float(opacity));
    }
    if let Some(g) = grid {
        apply_grid_shear(&mut l, shear_keys, clock, duration)?;
        set(&mut l, "fc_grid_anchor", V::Vec2(Vec2::new(g.anchor[0], g.anchor[1])));
        set(&mut l, "fc_grid_cell", V::Vec2(Vec2::new(g.cell[0], g.cell[1])));
        set(&mut l, "fc_grid_border", V::Float(g.border));
        set(&mut l, "fill_color", V::Color(g.rgba));
    }
    if base_geometry {
        set(&mut l, "fc_base_preview", V::Bool(true));
    }
    if outline {
        set(&mut l, "fc_vector_outline", V::Bool(true));
        set(&mut l, "fc_encoded_over", V::Bool(encoded));
        if let Some((color, mode)) = overlay {
            set(&mut l, "fc_style_color", V::Color(color));
            set(&mut l, "fc_style_mode", V::Text(mode.into()));
        }
    }
    if let Some(mode) = blend {
        set(&mut l, "fc_vector_blend", V::Text(mode.into()));
    }
    if let Some((rgb, radius, gain, threshold)) = glow {
        if unknown_palette {
            set(&mut l, "fc_source_glow", V::Bool(true));
        }
        set(&mut l, "fc_glow_add", V::Bool(glow_add));
        set(&mut l, "fc_glow_alpha", V::Bool(glow_alpha));
        set(&mut l, "fc_glow_a", V::Color(rgb));
        if let Some(end) = glow_end {
            set(&mut l, "fc_glow_b", V::Color(end));
        }
        set(&mut l, "fc_glow_radius", V::Float(radius));
        set(&mut l, "fc_glow_gain", V::Float(gain));
        set(&mut l, "fc_glow_threshold", V::Float(threshold));
    }
    // Match radial interpolation to the imported SDR blend space. Keep
    // the switch editable for ramps authored with a different transfer.
    if radial.is_some() && encoded {
        set(&mut l, "fc_encoded_gradient", V::Bool(true));
    }
    if let Some((start, end, [x, y], radius)) = radial {
        set(&mut l, "fill_kind", V::Choice(1));
        set(&mut l, "gradient_start", V::Color(start));
        set(&mut l, "gradient_end", V::Color(end));
        set(&mut l, "fc_gradient_center", V::Vec2(Vec2::new(x, y)));
        set(&mut l, "fc_gradient_radius", V::Float(radius));
    }
    if let Some((start, end, angle, offset)) = ramp {
        set(&mut l, "fill_kind", V::Choice(1));
        set(&mut l, "gradient_start", V::Color(start));
        set(&mut l, "gradient_end", V::Color(end));
        set(&mut l, "gradient_angle", V::Float(angle));
        set(&mut l, "gradient_offset", V::Float(offset));
    }
    attach_masks(&mut l, input.masks, clock, duration)?;
    if let Some((start, end)) = window {
        visibility(&mut l, start, end, clock, duration)?;
    }
    set(&mut l, "rotation", V::Float(input.rotation));
    set(&mut l, "opacity", V::Float(input.opacity));
    set(&mut l, "scale", V::Float(input.scale));
    if let Some(horizontal) = width {
        set(&mut l, "uniform_scale", V::Bool(false));
        set(&mut l, "scale_width", V::Float(horizontal));
        animate(l.params.get_mut("scale_width")?, clock, duration, width_keys.into_iter().map(|(t, v)| (t, V::Float(v))))?;
    }
    for (name, keys) in [("scale", input.keys), ("opacity", input.opacities), ("rotation", input.rotations)] {
        animate(l.params.get_mut(name)?, clock, duration, keys.into_iter().map(|(t, v)| (t, V::Float(v))))?;
    }
    animate(l.params.get_mut("position")?, clock, duration, input.positions.into_iter().map(|(t, [x, y])| (t, V::Vec2(Vec2::new(x, y)))))?;
    Some(l)
}

// The gate is separate from opacity so edits cannot extend a trimmed layer.
fn visibility(layer: &mut EffectInstance, start: i32, end: i32, clock: (u64, u64), duration: Tick) -> Option<()> {
    if start >= end || clock.0 == 0 || clock.1 == 0 || duration <= Tick::ZERO {
        return None;
    }
    let at = |unit| {
        let scaled = (i128::from(unit) * i128::from(TICKS_PER_SECOND)).checked_mul(i128::from(clock.0))?;
        let div = i128::from(clock.1);
        i64::try_from(scaled.div_euclid(div) + i128::from(scaled.rem_euclid(div) != 0)).ok()
    };
    let (first, last) = (at(start)?.clamp(0, duration.0), at(end)?.clamp(0, duration.0));
    if first == 0 && last == duration.0 {
        return Some(());
    }
    let mut gate = Param::new(V::Float(0.));
    if first < last {
        if first > 0 {
            gate.put_keyframe(Tick(first - 1), V::Float(0.));
        }
        gate.put_keyframe(Tick(first), V::Float(1.));
        gate.put_keyframe(Tick(last - 1), V::Float(1.));
        gate.put_keyframe(Tick(last), V::Float(0.));
    }
    layer.params.insert("fc_native_visibility".into(), gate);
    Some(())
}

/// Convert the same rational clock as layer animation. Preserve the first
/// key beyond a trim edge so the mask can interpolate up to the cut.
fn attach_masks(layer: &mut EffectInstance, masks: Vec<craft_mogrt::composition::masks::Mask>, clock: (u64, u64), duration: Tick) -> Option<()> {
    if masks.is_empty() {
        return Some(());
    }
    let (encoded, animated) = mask_records(&masks, clock, duration)?;
    set(layer, "fc_native_mask", V::Text(encoded));
    if animated {
        layer.params.insert("fc_native_mask_time".into(), animation_clock(duration));
    }
    Some(())
}

fn animation_clock(duration: Tick) -> Param {
    let mut time = Param::new(V::Float(0.));
    time.put_keyframe(Tick::ZERO, V::Float(0.));
    time.put_keyframe(duration, V::Float(duration.seconds()));
    time
}

fn mask_records(masks: &[craft_mogrt::composition::masks::Mask], clock: (u64, u64), duration: Tick) -> Option<(String, bool)> {
    if masks.len() > 16 || clock.0 == 0 || clock.1 == 0 || duration <= Tick::ZERO {
        return None;
    }
    let mut records = Vec::new();
    let mut animated = false;
    for m in masks {
        let mut keys = vec![];
        let mut prev = None;
        for (units, vertices) in &m.keys {
            let units = *units;
            let (opacity, feather, expansion) = m.sample_edges(units);
            let tick =
                i64::try_from((i128::from(units) * i128::from(TICKS_PER_SECOND)).checked_mul(i128::from(clock.0))?.checked_div(i128::from(clock.1))?).ok()?;
            if tick < 0 || prev.is_some_and(|p| p >= tick) {
                return None;
            }
            prev = Some(tick);
            keys.push(serde_json::json!({"tick":tick,"vertices":vertices,"opacity":opacity,"feather":feather,"expansion":expansion}));
            if tick >= duration.0 {
                break;
            }
        }
        if keys.is_empty() {
            return None;
        }
        animated |= keys.len() > 1;
        records.push(serde_json::json!({"mode":m.mode,"inverted":m.inverted,"keys":keys}));
    }
    let encoded = serde_json::to_string(&records).ok()?;
    if encoded.len() > 1 << 20 {
        return None;
    }
    Some((encoded, animated))
}

/// A trimmed composition can start or end between keys. Sample its linear
/// curves before discarding outside keys, so the motion inside stays intact.
fn animate(param: &mut Param, clock: (u64, u64), duration: Tick, keys: impl Iterator<Item = (i32, V)>) -> Option<()> {
    if clock.0 == 0 || clock.1 == 0 {
        return None;
    }
    for (units, value) in keys {
        let ticks = (i128::from(units) * i128::from(TICKS_PER_SECOND)).checked_mul(i128::from(clock.0))?.checked_div(i128::from(clock.1))?;
        let t = Tick(i64::try_from(ticks).ok()?);
        if let Some(first) = param.keyframes.first() {
            t.0.checked_sub(first.time.0)?;
            if t <= param.keyframes.last()?.time {
                return None;
            }
        }
        param.put_keyframe(t, value);
    }
    if param.keyframes.first().is_some_and(|k| k.time < Tick::ZERO) {
        param.put_keyframe(Tick::ZERO, param.value_at(Tick::ZERO));
    }
    if param.keyframes.last().is_some_and(|k| k.time > duration) {
        param.put_keyframe(duration, param.value_at(duration));
    }
    param.keyframes.retain(|k| (Tick::ZERO..=duration).contains(&k.time));
    Some(())
}

/// Apply only a published value with a known channel and an actual destination.
/// In particular every new text layer has shadow parameters, even when its
/// source has no shadow. Those defaults are not an effect binding.
fn bind(layer: &mut EffectInstance, item: &craft_mogrt::Item, channel: Channel) -> Option<TemplateControl> {
    let Role::Editable { default, .. } = &item.role else { return None };
    if matches!(channel, Channel::Color | Channel::Opacity | Channel::Only | Channel::ShadowDistance | Channel::ShadowSoftness)
        && layer.params.get("shadow")?.value != V::Bool(true)
    {
        return None;
    }
    let (param, kind, value) = match (channel, default) {
        (Channel::Text, DefaultValue::Text(t)) => ("text", ControlKind::Text, V::Text(t.clone())),
        (Channel::Color, DefaultValue::Rgba(c)) => ("shadow_color", ControlKind::Color, V::Color(c.map(|v| v as f32))),
        (Channel::Only, DefaultValue::Checkbox(b)) => ("shadow_only", ControlKind::Checkbox, V::Bool(*b)),
        (Channel::Opacity, DefaultValue::Slider { value, min: Some(0.), max: Some(100.) }) => ("shadow_opacity", ControlKind::Slider, V::Float(*value)),
        (Channel::ShadowDistance, DefaultValue::Slider { value, .. }) => ("shadow_distance", ControlKind::Slider, V::Float(*value)),
        (Channel::ShadowSoftness, DefaultValue::Slider { value, .. }) => ("shadow_blur", ControlKind::Slider, V::Float(*value)),
        (Channel::Rotation, DefaultValue::Slider { value, .. }) => ("rotation", ControlKind::Slider, V::Float(*value)),
        (Channel::LayerOpacity, DefaultValue::Slider { value, .. }) => ("opacity", ControlKind::Slider, V::Float(*value)),
        _ => return None,
    };
    if layer.params.get(param)?.is_animated() {
        return None;
    }
    let (min, max) = match default {
        DefaultValue::Slider { min, max, .. } => (*min, *max),
        _ => (None, None),
    };
    set(layer, param, value);
    Some(TemplateControl { id: item.id.clone(), name: item.label.clone(), kind, layer: layer_uid(layer), param: param.into(), min, max })
}

pub(super) fn resolve(source: &Template, comp: Composition, id: &str, duration: Tick, canvas: [u32; 2]) -> Option<NativeGraphic> {
    let mut layers = Vec::new();
    let mut ids = Vec::new();
    let clock = comp.key_time_ratio();
    for layer in comp.layers.into_iter().rev() {
        ids.push((layer.composition, layer.id));
        layers.push(build(layer, clock, duration)?);
    }
    ensure_uids(&mut layers);
    let mut controls = Vec::new();
    let mut ids_for_controls = ControlIds::new(source);
    for item in &source.items {
        let Role::Editable { font, .. } = &item.role else { continue };
        let target = comp.controls.get(&item.id)?;
        let l = layers.get_mut(ids.iter().position(|v| *v == (target.composition, target.layer))?)?;
        let control = bind(l, item, target.channel)?;
        if item.hidden {
            continue;
        }
        controls.push(control);
        if let Some(style) = font {
            ids_for_controls.font_controls(&mut controls, item, l, style);
        }
    }
    let template = GraphicsTemplate { id: id.into(), name: source.name.clone(), canvas, duration, layers, controls, ..Default::default() };
    template.validate().ok()?;
    Some(NativeGraphic { template, warnings: vec!["Converted to native layers. Fonts, styling and layout may differ.".into()] })
}

/// Generated appearance controls must never shadow a published property ID.
struct ControlIds(std::collections::HashSet<String>);

impl ControlIds {
    fn new(source: &Template) -> Self {
        Self(source.items.iter().map(|item| item.id.clone()).collect())
    }

    fn extra(&mut self, controls: &mut Vec<TemplateControl>, item: &craft_mogrt::Item, l: &EffectInstance, param: &str, label: &str, kind: ControlKind) {
        let (min, max) = if param == "size" { (Some(1.), Some(2000.)) } else { (None, None) };
        let mut id = format!("{}_{param}", item.id);
        while !self.0.insert(id.clone()) {
            id.push('_');
        }
        controls.push(TemplateControl { id, name: format!("{} · {label}", item.label), kind, layer: layer_uid(l), param: param.into(), min, max });
    }

    fn font_controls(&mut self, controls: &mut Vec<TemplateControl>, item: &craft_mogrt::Item, l: &EffectInstance, style: &craft_mogrt::TextStyle) {
        if style.edit_face {
            self.extra(controls, item, l, "font", "Font", ControlKind::Font)
        }
        if style.edit_size {
            self.extra(controls, item, l, "size", "Size", ControlKind::Slider)
        }
        if style.edit_faux {
            self.extra(controls, item, l, "faux_bold", "Faux bold", ControlKind::Checkbox);
            self.extra(controls, item, l, "faux_italic", "Faux italic", ControlKind::Checkbox);
        }
    }
}

/// Recover visible source text as independent native titles. Never infer a
/// connection between an unbound effect and a title or play a preview movie.
pub(in crate::graphic_templates) fn titles(source: &Template, id: &str, duration: Tick, canvas: [u32; 2]) -> Option<(NativeGraphic, usize)> {
    if !matches!(source.project, Some(craft_mogrt::Project::Aep { .. } | craft_mogrt::Project::Prproj { .. })) || duration <= Tick::ZERO || canvas.contains(&0)
    {
        return None;
    }
    let fields: Vec<_> = source
        .items
        .iter()
        .filter_map(|item| {
            let Role::Editable { default: DefaultValue::Text(value), font } = &item.role else { return None };
            (!item.hidden).then_some((item, value, font))
        })
        .collect();
    if fields.iter().all(|(_, v, _)| v.trim().is_empty()) || fields.len() > 24 || fields.iter().any(|(_, v, _)| v.len() > 4096) {
        return None;
    }
    let placements = match &source.project {
        Some(craft_mogrt::Project::Prproj { bytes }) => craft_prproj::read_text_placements(bytes, canvas).unwrap_or_default(),
        _ => Vec::new(),
    };
    let mut placed = 0;
    let [w, h] = canvas.map(f64::from);
    let line = h * 0.72 / fields.len() as f64;
    let mut layers = vec![];
    for (index, (_, value, style)) in fields.iter().enumerate() {
        let cols = value.lines().map(|s| s.chars().count()).max().unwrap_or(1).max(1) as f64;
        let size = style
            .as_ref()
            .and_then(|s| s.size_px)
            .unwrap_or(h * 0.10)
            .min(w * 1.2 / cols)
            .min(line * 0.72 / value.lines().count().max(1) as f64)
            .clamp(1., 2000.);
        let pos = Vec2::new(w / 2., h * 0.14 + line * (index as f64 + 0.5) + size * 0.32);
        let mut l = graphic::new_text_layer(value, pos, size);
        set(&mut l, "align", V::Choice(1));
        if let Some(face) = style.as_ref().and_then(|s| s.face.as_ref()) {
            set(&mut l, "font", V::Text(face.clone()))
        }
        let mut matches = placements.iter().filter_map(|layer| {
            let craft_prproj::GraphicContent::Text { text, face } = &layer.content else { return None };
            (!value.trim().is_empty() && text == *value).then_some((layer, face))
        });
        if let Some((layer, face)) = matches.next()
            && matches.next().is_none()
            && fields.iter().filter(|(_, s, _)| s == value).count() == 1
        {
            placed += 1;
            let [x, y] = layer.position;
            set(&mut l, "position", V::Vec2(Vec2::new(x, y)));
            set(&mut l, "scale", V::Float(layer.scale));
            set(&mut l, "align", V::Choice(0));
            set(&mut l, "size", V::Float(style.as_ref().and_then(|s| s.size_px).unwrap_or(100.)));
            if let Some(appearance) = layer.text_style {
                let [r, g, b] = appearance.fill.map(|v| f32::from(v) / 255.);
                set(&mut l, "size", V::Float(f64::from(appearance.size)));
                set(&mut l, "align", V::Choice(appearance.alignment));
                set(&mut l, "fill_color", V::Color([r, g, b, 1.]));
            }
            if !face.is_empty() {
                set(&mut l, "font", V::Text(face.clone()));
            }
        } else if style.as_ref().and_then(|s| s.face.as_ref()).is_none()
            && let [face] = source.fonts.as_slice()
        {
            set(&mut l, "font", V::Text(face.clone()));
        }
        layers.push(l);
    }
    ensure_uids(&mut layers);
    let mut controls = vec![];
    let mut ids = ControlIds::new(source);
    for ((item, _, _), l) in fields.into_iter().zip(&layers) {
        controls.push(TemplateControl {
            id: item.id.clone(),
            name: item.label.clone(),
            kind: ControlKind::Text,
            layer: layer_uid(l),
            param: "text".into(),
            ..Default::default()
        });
        ids.extra(&mut controls, item, l, "font", "Font", ControlKind::Font);
        ids.extra(&mut controls, item, l, "size", "Size", ControlKind::Slider);
        ids.extra(&mut controls, item, l, "position", "Position", ControlKind::Position);
        ids.extra(&mut controls, item, l, "fill_color", "Fill", ControlKind::Color);
    }
    let template = GraphicsTemplate { id: id.into(), name: source.name.clone(), canvas, duration, layers, controls, ..Default::default() };
    template.validate().ok()?;
    Some((
        NativeGraphic {
            template,
            warnings: vec![format!("Text only. Matched {placed} static text placements. Styling may differ. Animation, effects and media are unavailable.")],
        },
        placed,
    ))
}
fn bind_partial(
    source: &Template,
    links: &std::collections::HashMap<String, craft_mogrt::composition::Target>,
    layer: &mut EffectInstance,
    controls: &mut Vec<TemplateControl>,
    key: (u32, u32),
    fixed_rotation: bool,
    fixed_opacity: bool,
) {
    let uid = layer_uid(layer);
    // A slider on a different composition can reuse the same layer ID.
    // Only the reader's exact target permits binding it to this layer.
    for item in source.items.iter().filter(|i| !i.hidden) {
        let Some(target) = links.get(&item.id) else { continue };
        if (target.composition, target.layer) != key
            || target.channel == Channel::Text
            || (target.channel == Channel::Rotation && !fixed_rotation)
            || (target.channel == Channel::LayerOpacity && !fixed_opacity)
            || links.values().filter(|t| *t == target).count() != 1
            || controls.iter().any(|c| c.id == item.id)
        {
            continue;
        }
        if let Some(control) = bind(layer, item, target.channel) {
            controls.retain(|c| c.layer != uid || c.param != control.param);
            controls.push(control);
        }
    }
}

/// Source-free diagnostics for inspecting a partial projection before
/// placement. Track counts do not certify visible animation.
pub(super) fn projection_summary(comp: &Composition) -> serde_json::Value {
    let omissions =
        comp.layers.iter().flat_map(|l| l.omitted_channels().into_iter().chain(l.matte_omissions().iter().copied())).collect::<std::collections::BTreeSet<_>>();
    let projections = comp.layers.iter().flat_map(|l| l.projected_channels()).collect::<std::collections::BTreeSet<_>>();

    let layers = &comp.layers;
    let nested = nested::enabled(layers);
    let spatial = spaces::available(layers, &nested);
    // Ordinals refer only to this projection, before mapping and reordering.
    // Report reader-defined categories and counts, never source IDs or values.
    const MAX_LAYER_REPORTS: usize = 256;
    let layer_losses = layers
        .iter()
        .take(MAX_LAYER_REPORTS)
        .enumerate()
        .map(|(ordinal, layer)| {
            let kind = match &layer.content {
                Content::Text { .. } => "text",
                Content::Rectangle { .. } => "rectangle",
                _ => "other",
            };
            let characters = layer.character_tracks();
            serde_json::json!({
                "ordinal":ordinal,
                "nestedDepth":if nested[ordinal] { layer.nested_groups().len() } else { 0 },
                "readerDepth": layer.nested_groups().len(),
                "readerSpatial": !layer.nested_spaces().is_empty(),
                "eligibleSpatial": spatial[ordinal],
                "effects":handoff::effects(layer),
                "kind":kind,
                "omitted":layer.omitted_channels(),
                "projected":layer.projected_channels(),
                "matteOmissions":layer.matte_omissions(),
                "omittedMatte":layer.omitted_matte(),
                "omittedAnimation":layer.omitted_animation(),
                "omittedParentExpression":layer.omitted_parent_expression(),
                "positionTrack":layer.positions.len()>1,
                "scaleTrack":layer.keys.len()>1 || layer.horizontal_keys().len()>1,
                "opacityTrack":layer.opacities.len()>1,
                "rotationTrack":layer.rotations.len()>1,
                "characterAnimators":characters.len(),
                "characterTracks":characters.iter().flatten().filter(|track|track.len()>1).count(),
                "masks":layer.masks.len(),
                "maskTracks":layer.masks.iter().filter(|mask|mask.keys.len()>1).count(),
                "trimmed":layer.visible_time_range().is_some()
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
    "layerLosses":layer_losses,
    "layerLossesTruncated":layers.len()>MAX_LAYER_REPORTS,
    "nestedLayers":nested.iter().filter(|&&active|active).count(),
    "nestedSpatialLayers":spatial.iter().filter(|&&yes|yes).count(),
    "nestedBlurLayers":layers.iter().zip(&spatial).filter(|(l,yes)|**yes && l.nested_spaces().iter().any(|s|s.blur.is_some())).count(),
    "nestedMaskLayers":layers.iter().zip(&spatial).filter(|(l,yes)|**yes && l.nested_spaces().iter().any(|s|!s.masks.is_empty())).count(),
    "nestedSpatialFallbackLayers":nested.iter().zip(&spatial).filter(|(yes,ok)|**yes && !**ok).count(),
    "nestedFallbackLayers":layers.iter().zip(&nested).filter(|(l,active)| !**active && !l.nested_groups().is_empty()).count(),
    "nestedMaxDepth":layers.iter().zip(&nested).filter(|(_,active)|**active).map(|(l,_)|l.nested_groups().len()).max().unwrap_or(0),
    "nestedOpacityLayers":layers.iter().zip(&nested).filter(|(l,active)|**active && l.nested_groups().iter().any(|g|g.2!=100. || !g.3.is_empty())).count(),
    "switchedOutlines": layers.iter().filter(|l| !l.visibility_conditions().is_empty() && matches!(l.content,Content::Rectangle{width,..} if width>0.))
        .map(|l|serde_json::json!({"activeOn":l.visibility_conditions().first().map(|v|v.1),
        "paint":l.omitted_channels().into_iter().filter(|s|["color","overlay","stroke","tritone","fill","opacity"].iter().any(|t|s.contains(t))).collect::<Vec<_>>(),
        "publishedMid":l.midtone().and_then(|(src,_,_)|comp.controls.iter().position(|(_,t)|(t.composition,t.layer)==(src.0,src.1)&&t.channel==Channel::FillSource{effect:src.2,parameter:src.3})),
        "publishedEdge":l.stroke_source().and_then(|src|comp.controls.iter().position(|(_,t)|(t.composition,t.layer)==(src.0,src.1)&&t.channel==Channel::FillSource{effect:src.2,parameter:src.3})),
        "sameInk":l.midtone().is_some_and(|(id,_,_)|Some(id)==l.stroke_source()),"mid":l.midtone().is_some(),"overlay":l.overlay_source().is_some(),"fill":l.fill_source().is_some(),"stroke":l.stroke_source().is_some()})).collect::<Vec<_>>(),
    "pathBlendModes":layers.iter().filter(|l|l.vector_gradient().is_some()).filter_map(|l|l.vector_blend()).collect::<Vec<_>>(),
    "gridLayers":layers.iter().filter(|l|l.grid().is_some()).count(),
    "shapePreviews":layers.iter().filter(|l|l.omitted_channels().contains(&"vector_base_geometry")).count(),
    "characterAnimators":layers.iter().map(|l|l.character_tracks().len()).sum::<usize>(),
    "authoredGradients":layers.iter().filter(|l|!l.vector_alpha_stops().is_empty()).count(),
    "linkedGradientMidtones":layers.iter().filter(|l|!l.midtone_weights().is_empty()).count(),
    "vectorGradients":layers.iter().filter(|l|l.vector_gradient().is_some()).count(),
    "radialLayers":layers.iter().filter(|l|l.solid_radial().is_some()).count(),
    "glowLayers":layers.iter().filter(|l|l.glow().is_some()).count(),
    "strokeSources":layers.iter().filter(|l|l.stroke_source().is_some()).count(),
    "fillSources":layers.iter().filter(|l|l.fill_source().is_some()).count(),
    "fillBindings":comp.controls.values().filter(|t|matches!(t.channel,Channel::FillSource{..})).count(),
    "channels":omissions,
    "formulas":projections,
    "masks":layers.iter().map(|l|l.masks.len()).sum::<usize>(),
    "invertedPlates":layers.iter().flat_map(|l|&l.masks).filter(|m|m.mode=="subtract").count(),
    "estimatedGroups":layers.iter().filter(|l|l.masks.len()>1 && l.matte_omissions().contains(&"approximate_matte_bounds")).count(),
    "maskTracks":layers.iter().flat_map(|l|&l.masks).filter(|m|m.keys.len()>1).count(),
    "positionTracks":layers.iter().filter(|l|l.positions.len()>1).count(),
    "scaleTracks":layers.iter().filter(|l|l.keys.len()>1||l.horizontal_keys().len()>1).count(),
    "opacityTracks":layers.iter().filter(|l|l.opacities.len()>1).count(),
    "trims":layers.iter().filter(|l|l.visible_time_range().is_some()).count()
    })
}

fn apply_projection_flags(native: &mut EffectInstance, fill_id: Option<String>, sibling_width: bool, estimated_group: bool, text_matte: bool) {
    if let Some(id) = fill_id {
        set(native, "fc_fill_link", V::Text(id));
    }
    if sibling_width {
        set(native, "fc_sibling_width_hint", V::Bool(true));
    }
    if estimated_group {
        set(native, "fc_estimated_group_matte", V::Bool(true));
    }
    if text_matte {
        set(native, "fc_fit_text_matte", V::Bool(true));
    }
}

// Trace one published color to all affected instances. A text group can
// contain several differently colored copies, each with its own source.
fn link_plate_colors(plate: &mut EffectInstance, mid: Option<(String, [f32; 4], [f32; 2])>, overlay: Option<String>) {
    if let Some((id, color, [fill, stroke])) = mid {
        set(plate, "fc_mid_link", V::Text(id));
        set(plate, "fc_mid_color", V::Color(color));
        set(plate, "fc_mid_original", V::Color(color));
        set(plate, "fc_mid_weights", V::Vec2(Vec2::new(fill.into(), stroke.into())));
    }
    if let Some(id) = overlay
        && let Some(color) = plate.params.get("fc_style_color").and_then(|p| p.value.as_color())
    {
        set(plate, "fc_overlay_opacity", V::Float(color[3].into()));
        set(plate, "fc_overlay_link", V::Text(id));
    }
}

fn link_ramp(plate: &mut EffectInstance, links: [Option<String>; 2]) {
    for (link, key) in links.into_iter().zip(["fc_ramp_start_link", "fc_ramp_end_link"]) {
        if let Some(id) = link {
            set(plate, key, V::Text(id));
        }
    }
}

fn link_glow(layer: &mut EffectInstance, ids: [Option<String>; 2]) {
    for (id, k) in ids.into_iter().zip(["fc_glow_a", "fc_glow_b"]) {
        if let Some(id) = id
            && layer.params.contains_key(k)
        {
            set(layer, &format!("{k}_link"), V::Text(id));
        }
    }
}
fn appearance_warnings(template: &GraphicsTemplate, warnings: &mut Vec<String>, source_glow: bool, vector: bool) {
    if source_glow {
        warnings.push(
            "A glow palette is unavailable. FilmCraft uses the editable text color for that glow. Disable Use text color for unresolved glow to omit it."
                .into(),
        );
    }
    if vector {
        warnings.push("Recovered vector artwork uses approximate opacity, gradients, strokes and path timing.".into());
    }
    if template.layers.iter().any(|l| l.params.contains_key("fc_char_0_0")) {
        warnings.push("Character offsets use the edited text. Random order, character ranges and timing may differ.".into());
    }
    if template.layers.iter().any(|l| l.params.contains_key("fc_gradient_radius")) {
        warnings.push("Radial background is approximate. Scatter, matte strokes and transparency may differ.".into());
    }
    if template.layers.iter().any(|l| l.params.contains_key("fc_glow_radius")) {
        warnings.push("Glow uses masked pixels and may use the stored radius when a formula is unavailable. Color, falloff and blending may differ.".into());
    }
}
// Preview colors are selected from imported background ramps. They never
// enter the reader's source data or become published control bindings.
fn palette(layers: &[Layer]) -> Option<[[f32; 4]; 2]> {
    let mut colors = Vec::new();
    for l in layers {
        if let Some((a, b)) = l.solid_radial().map(|(a, b, ..)| (a, b)).or_else(|| l.solid_ramp().map(|(a, b, ..)| (a, b))) {
            colors.extend([a, b]);
        }
    }
    let brightness = |c: &[f32; 4]| (c[0] * 0.2126 + c[1] * 0.7152 + c[2] * 0.0722) * c[3];
    colors.sort_by(|a, b| brightness(a).total_cmp(&brightness(b)));
    Some([*colors.last()?, *colors.first()?])
}

fn build_plate(input: Layer, clock: (u64, u64), duration: Tick, palette: Option<[[f32; 4]; 2]>) -> Option<EffectInstance> {
    let blend = input.vector_blend();
    let weights = input.midtone_weights().to_vec();
    let stored_path = input.omitted_channels().contains(&"gradient_stored_path");
    let alpha = input.vector_alpha_stops().to_vec();
    let known = input.vector_gradient_opacity_known();
    let gradient = input.vector_gradient().map(|(radial, a, b, stops)| (radial, a, b, stops.to_vec(), input.vector_gradient_opacity()));
    let mut plate = build(input, clock, duration)?;
    let Some((radial, a, b, mut stops, opacity)) = gradient else { return Some(plate) };
    if stops.is_empty() {
        let Some([start, end]) = palette else { return Some(plate) };
        // A dark ramp in overlay mode suppresses the underlying artwork.
        // Use a white highlight fading to transparency in that preview.
        let (start, end) = match blend {
            Some("overlay" | "multiply") => ([1.; 4], [end[0], end[1], end[2], 0.]),
            _ => (start, end),
        };
        // Match the editable hex transport so a round-trip restores every preview pixel.
        let quantize = |c: [f32; 4]| c.map(|v| (v * 255.).round() / 255.);
        stops = vec![(0., quantize(start)), (1., quantize(end))];
        set(&mut plate, "fc_path_preview", V::Bool(true));
    }
    if !(2..=64).contains(&stops.len()) {
        return None;
    }
    if !weights.is_empty() && weights.len() == stops.len() {
        set(&mut plate, "fc_path_mid_weights", V::Text(serde_json::to_string(&weights).ok()?));
    }
    if !alpha.is_empty() {
        // Matching counts can reuse swatch alpha, even with distinct positions.
        // Different counts require a standalone transparency track.
        for (i, (at, value)) in alpha.iter().enumerate() {
            set(&mut plate, &format!("fc_path_alpha_pos_{i}"), V::Float(at * 100.));
            if alpha.len() == stops.len() {
                stops[i].1[3] = *value;
            } else {
                set(&mut plate, &format!("fc_path_alpha_value_{i}"), V::Float(f64::from(*value) * 100.));
            }
        }
    }
    for (i, (pos, color)) in stops.iter().enumerate() {
        if alpha.is_empty() {
            set(&mut plate, &format!("fc_path_alpha_pos_{i}"), V::Float(pos * 100.));
        }
        if i > 0 && i + 1 < stops.len() {
            set(&mut plate, &format!("fc_path_color_{i}"), V::Color(*color));
        }
    }
    set(&mut plate, "fc_path_stops", V::Text(serde_json::to_string(&stops).ok()?));
    set(&mut plate, "fc_path_from", V::Vec2(Vec2::new(a[0], a[1])));
    set(&mut plate, "fc_path_to", V::Vec2(Vec2::new(b[0], b[1])));
    if stored_path {
        set(&mut plate, "fc_path_stored", V::Bool(true));
    }
    if !known {
        set(&mut plate, "fc_path_coverage_estimate", V::Bool(true));
    }
    set(&mut plate, "fc_path_opacity", V::Float(if known { opacity * 100. } else { 50. }));
    set(&mut plate, "fc_path_radial", V::Bool(radial));
    set(&mut plate, "fill_kind", V::Choice(1));
    set(&mut plate, "gradient_start", V::Color(stops.first()?.1));
    set(&mut plate, "gradient_end", V::Color(stops.last()?.1));
    Some(plate)
}

// In a partial preview, matching stroked decorations can borrow the
// shading of a repeated title. Require one unambiguous chromatic family.
// This is an editable estimate, never a binding to a published control.
fn accent_style(layer: &EffectInstance, layers: &[EffectInstance]) -> Option<(V, f64)> {
    let p = &layer.params;
    if !p.contains_key("fc_vector_outline")
        || ["fc_path_stops", "fc_style_color", "fc_gradient_style", "fc_fill_link"].iter().any(|k| p.contains_key(*k))
        || p.get("stroke")?.value != V::Bool(true)
    {
        return None;
    }
    let chroma = |rgba: [f32; 4]| {
        let [r, g, b, a] = rgba;
        let mean = (r + g + b) / 3.;
        let v = [r - mean, g - mean, b - mean];
        let len = v[0].hypot(v[1]).hypot(v[2]);
        (a > 0. && len > 0.12).then(|| v.map(|x| x / len))
    };
    let color = chroma(p.get("fill_color")?.value.as_color()?)?;
    let same = layers
        .iter()
        .filter(|other| {
            other.params.contains_key("fc_vector_outline") && ["stroke", "stroke_color", "fill_color"].iter().all(|k| other.params.get(*k) == p.get(*k))
        })
        .count();
    if same < 2 {
        return None;
    }
    let mut matches = layers.iter().filter(|v| v.effect == graphic::TEXT_LAYER).filter_map(|v| {
        let ink = chroma(v.params.get("fill_color")?.value.as_color()?)?;
        let dot = ink.into_iter().zip(color).map(|(a, b)| a * b).sum::<f32>();
        if dot < std::f32::consts::FRAC_1_SQRT_2 {
            return None;
        }
        let ramp = &v.params.get("fc_gradient_style")?.value;
        let amount = v.params.get("fc_gradient_amount")?.value.as_f64()?;
        (amount > 0.).then_some((ramp, amount))
    });
    let (ramp, amount) = matches.next()?;
    if matches.next()? != (ramp, amount) || matches.any(|m| m != (ramp, amount)) {
        return None;
    }
    Some((ramp.clone(), amount.min(75.)))
}

fn accent_controls(t: &mut GraphicsTemplate, warnings: &mut Vec<String>) {
    let mut count = 0;
    for i in 0..t.layers.len() {
        let Some((style, amount)) = accent_style(&t.layers[i], &t.layers) else { continue };
        let layer = &mut t.layers[i];
        set(layer, "fc_gradient_style", style);
        set(layer, "fc_gradient_amount", V::Float(amount));
        count += 1;
        let uid = layer_uid(layer);
        t.controls.push(TemplateControl {
            id: format!("filmcraft.accent.{uid}"),
            name: format!("Accent {count} · Estimated shading (%)"),
            kind: ControlKind::Slider,
            layer: uid,
            param: "fc_gradient_amount".into(),
            min: Some(0.),
            max: Some(100.),
        });
    }
    if count > 0 {
        warnings.push("Matching outlines use the title gradient as an estimate. Set Estimated shading to zero for the original flat paint.".into());
    }
}

fn artwork_controls(template: &mut GraphicsTemplate, rect_preview: bool, path_warnings: &mut Vec<String>) {
    if rect_preview {
        path_warnings.push("Some rectangle decorations use stored values. Their placement, opacity and timing may differ.".into());
    }
    grid_controls(template);
    for (i, layer) in template.layers.iter().filter(|l| l.params.contains_key("fc_gradient_radius")).enumerate() {
        let uid = layer_uid(layer);
        for (param, label, kind) in [
            ("gradient_start", "Inner color", ControlKind::Color),
            ("gradient_end", "Outer color", ControlKind::Color),
            ("fc_gradient_center", "Center", ControlKind::Position),
            ("fc_encoded_gradient", "Interpolate in sRGB", ControlKind::Checkbox),
        ] {
            if layer.params.contains_key(param) && !template.controls.iter().any(|c| c.layer == uid && c.param == param) {
                template.controls.push(TemplateControl {
                    id: format!("filmcraft.background.{uid}.{param}"),
                    name: format!("Radial background {} · {label}", i + 1),
                    kind,
                    layer: uid,
                    param: param.into(),
                    min: None,
                    max: None,
                });
            }
        }
    }
    for (i, layer) in template.layers.iter().filter(|l| l.params.contains_key("fc_vector_outline") && !l.params.contains_key("fc_path_stops")).enumerate() {
        let uid = layer_uid(layer);
        for (param, label) in [("fill_color", "Fill"), ("stroke_color", "Stroke"), ("fc_style_color", "Overlay")] {
            if !layer.params.contains_key(param)
                || (param == "stroke_color" && layer.params.get("stroke").is_none_or(|p| p.value != V::Bool(true)))
                || (param == "fill_color" && layer.params[param].value.as_color().is_none_or(|c| c[3] == 0.))
            {
                continue;
            }
            template.controls.push(TemplateControl {
                id: format!("filmcraft.contour.{uid}.{param}"),
                name: format!("Contour {} · {label} color", i + 1),
                kind: ControlKind::Color,
                layer: uid,
                param: param.into(),
                min: None,
                max: None,
            });
        }
    }
    if template.layers.iter().any(|l| l.params.contains_key("fc_grid_cell")) {
        path_warnings
            .push("Grid preview shows the lines alone. Rotation and skew may be approximate. Additional effects and source blending may be absent.".into());
    }
}

fn grid_controls(template: &mut GraphicsTemplate) {
    for (i, layer) in template.layers.iter().filter(|l| l.params.contains_key("fc_grid_cell")).enumerate() {
        let uid = layer_uid(layer);
        for (param, label, kind) in [
            ("fc_grid_anchor", "Anchor", ControlKind::Position),
            ("fc_grid_cell", "Cell size", ControlKind::Position),
            ("fc_grid_border", "Line width", ControlKind::Slider),
            ("fill_color", "Color", ControlKind::Color),
        ] {
            template.controls.push(TemplateControl {
                id: format!("filmcraft.grid.{uid}.{param}"),
                name: format!("Grid {} · {label}", i + 1),
                param: param.into(),
                kind,
                layer: uid,
                min: (kind == ControlKind::Slider).then_some(0.),
                max: (kind == ControlKind::Slider).then_some(1000.),
            });
        }
    }
}

// Effects and masks that would keep foreground decorations clear of
// the lettering can be missing. Only move incomplete paths, keeping
// the order of verified layers and of the paths themselves stable.
fn keep_preview_behind_text(layers: &mut [EffectInstance]) {
    // Incomplete artwork is a separate background preview pass. Preserve
    // the original paint order within each pass and the instance paths on
    // both sides, even when a child is projected behind its parent text.
    if let Some(first) = layers.iter().position(|l| l.effect == graphic::TEXT_LAYER) {
        layers[first..].sort_by_key(|l| !l.params.contains_key("fc_base_preview"));
    }
}

fn shape_preview(template: &mut GraphicsTemplate, warnings: &mut Vec<String>) {
    let Some(first) = template.layers.iter().find(|l| l.params.contains_key("fc_base_preview")) else { return };
    template.controls.push(TemplateControl {
        id: "filmcraft.baseArtwork".into(),
        name: "Preview shapes without effects".into(),
        kind: ControlKind::Checkbox,
        layer: layer_uid(first),
        param: "fc_base_preview".into(),
        min: None,
        max: None,
    });
    warnings
        .push("Some paths are shown behind the text without their original effects or transforms. Disable Preview shapes without effects to hide these approximations.".into());
}

fn path_controls(template: &mut GraphicsTemplate, warnings: &mut Vec<String>) {
    let mut toggle = false;
    for (i, layer) in template.layers.iter().filter(|l| l.params.contains_key("fc_path_stops")).enumerate() {
        let uid = layer_uid(layer);
        let mut add = |name: String, param: &str, kind| {
            let slider = kind == ControlKind::Slider;
            let suffix = if slider && (param.starts_with("gradient_") || param.starts_with("fc_path_color_")) { ".alpha" } else { "" };
            template.controls.push(TemplateControl {
                id: format!("filmcraft.path.{uid}.{param}{suffix}"),
                name,
                kind,
                layer: uid,
                param: param.into(),
                min: slider.then_some(0.),
                max: slider.then_some(100.),
            })
        };
        if !toggle && layer.params.contains_key("fc_path_preview") {
            toggle = true;
            add("Preview missing gradient colors".into(), "fc_path_preview", ControlKind::Checkbox);
            warnings.push("Some gradient colors are unavailable. FilmCraft previews these fills using background colors or a white fade. Turn off Preview missing gradient colors to hide the substitute fills.".into());
        }
        if layer.params.contains_key("fc_style_color") {
            add(format!("Shape {} · Overlay color", i + 1), "fc_style_color", ControlKind::Color);
        }
        if layer.params.contains_key("fc_path_stored") {
            warnings.push(format!("Shape {} uses its stored path. Its path expression is unsupported.", i + 1));
        }
        if layer.params.contains_key("fc_path_coverage_estimate") {
            warnings.push(format!("Shape {} uses 50% preview opacity because the original fill opacity is unavailable.", i + 1));
        }
        add(format!("Shape {} · Fill opacity (%)", i + 1), "fc_path_opacity", ControlKind::Slider);
        for (label, key) in [("Start", "gradient_start"), ("End", "gradient_end")] {
            add(format!("Shape {} · {label} color", i + 1), key, ControlKind::Color);
        }
        for (label, key) in [("Start", "fc_path_from"), ("End", "fc_path_to")] {
            if layer.params.contains_key(key) {
                add(format!("Shape {} · {label} point", i + 1), key, ControlKind::Position);
            }
        }
        let n = (0..64).take_while(|k| layer.params.contains_key(&format!("fc_path_alpha_pos_{k}"))).count();
        if layer.params.contains_key("fc_path_alpha_value_0") {
            for k in 1..63 {
                let key = format!("fc_path_color_{k}");
                if !layer.params.contains_key(&key) {
                    break;
                }
                add(format!("Shape {} · Color {}", i + 1, k + 1), &key, ControlKind::Color);
            }
            for k in 0..n {
                let label = format!("Shape {} · Stop {}", i + 1, k + 1);
                add(format!("{label} opacity (%)"), &format!("fc_path_alpha_value_{k}"), ControlKind::Slider);
                add(format!("{label} alpha position (%)"), &format!("fc_path_alpha_pos_{k}"), ControlKind::Slider);
            }
            continue;
        }
        for k in 0..n {
            let label = format!("Shape {} · Stop {}", i + 1, k + 1);
            let color = if k == 0 {
                "gradient_start".to_string()
            } else if k + 1 == n {
                "gradient_end".to_string()
            } else {
                let key = format!("fc_path_color_{k}");
                add(format!("{label} color"), &key, ControlKind::Color);
                key
            };
            add(format!("{label} opacity (%)"), &color, ControlKind::Slider);
            add(format!("{label} alpha position (%)"), &format!("fc_path_alpha_pos_{k}"), ControlKind::Slider);
        }
    }
}

fn bind_glow_preview(template: &mut GraphicsTemplate) -> bool {
    let Some(l) = template.layers.iter().find(|l| l.params.contains_key("fc_source_glow")) else {
        return false;
    };
    template.controls.push(TemplateControl {
        id: "filmcraft.sourceGlow".into(),
        name: "Use text color for unresolved glow".into(),
        kind: ControlKind::Checkbox,
        layer: layer_uid(l),
        param: "fc_source_glow".into(),
        min: None,
        max: None,
    });
    true
}

fn bind_fills(source: &Template, template: &mut GraphicsTemplate) {
    let mut bound = std::collections::HashSet::new();
    for layer in &template.layers {
        for (key, param) in super::super::COLOR_LINKS {
            let Some(V::Text(id)) = layer.params.get(key).map(|p| &p.value) else { continue };
            let Some(item) = source.items.iter().find(|i| i.id == *id && !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Rgba(_), .. }))
            else {
                continue;
            };
            let uid = layer_uid(layer);
            template.controls.retain(|c| c.layer != uid || c.param != param || c.kind != ControlKind::Color);
            if bound.insert(id) {
                template.controls.push(TemplateControl {
                    id: id.clone(),
                    name: item.label.clone(),
                    kind: ControlKind::Color,
                    layer: uid,
                    param: param.into(),
                    min: None,
                    max: None,
                });
            }
        }
    }
}
fn mark_rebased(layer: &mut EffectInstance, rebased: bool, inner: Option<usize>) {
    if let Some(n) = inner {
        set(layer, "fc_inner_subtractors", V::Choice(n as u32));
    }
    if rebased {
        set(layer, "fc_rebased_strips", V::Bool(inner.is_none()));
    }
}
fn link_shadow(native: &mut EffectInstance, shadow_id: Option<String>) {
    if let Some(id) = shadow_id.as_ref().filter(|_| native.params.contains_key("fc_radial_color")) {
        set(native, "fc_radial_link", V::Text(id.clone()));
    } else if let Some(id) = shadow_id
        && native.params.get("shadow").is_some_and(|p| p.value == V::Bool(true))
    {
        set(native, "fc_shadow_link", V::Text(id));
    }
}
fn mark_plate(plate: &mut EffectInstance, plates: usize, extended: bool, follows_text: bool, glyph_matte: bool) {
    if glyph_matte {
        set(plate, "fc_nested_ink", V::Bool(true));
    }
    if extended {
        // Keep the identities of older, already editable contours.
        // Fresh IDs are otherwise allocated from the lowest free slot.
        plate.layer.get_or_insert_with(Default::default).uid = 1_000_000 + plates as u64;
        set(plate, "fc_extended_outline", V::Bool(true));
    }
    if follows_text {
        set(plate, "fc_text_group_decoration", V::Bool(true));
    }
}

// The partial reader attaches the project's transfer setting to recovered
// vector plates. Opacity is composited in that same space across the stack,
// including text, displaced passes and generated decorations. Leave stacks
// with no evidence or conflicting flags unchanged.
fn inherit_composition_transfer(layers: &mut [EffectInstance]) {
    // Per-character color passes are registered and displaced together.
    // Converting each pass separately changes their overlap colors.
    // Repeating a text layer alone does not imply channel separation.
    if layers.iter().any(|l| l.params.contains_key("fc_glitch_spread")) {
        return;
    }
    let mut flags = layers.iter().filter_map(|l| match &l.params.get("fc_encoded_over")?.value {
        V::Bool(v) => Some(*v),
        _ => None,
    });
    let Some(encoded) = flags.next() else { return };
    if flags.any(|v| v != encoded) {
        return;
    }
    for layer in layers {
        if !layer.params.contains_key("fc_encoded_over") {
            set(layer, "fc_encoded_over", V::Bool(encoded));
        }
    }
}

#[cfg(test)]
fn partial_text(
    source: &Template,
    comp: Composition,
    styles: std::collections::HashMap<String, Content>,
    id: &str,
    duration: Tick,
    canvas: [u32; 2],
) -> Option<(NativeGraphic, usize)> {
    let mut trace = Handoff::default();
    trace.begin(&comp);
    partial_with_trace(source, comp, styles, id, duration, canvas, &mut trace)
}

/// Apply only the reader's unambiguous text tracks. Keep the published
/// defaults, UIDs and editable fallback fields for all other visible titles.
pub(super) fn partial_with_trace(
    source: &Template,
    comp: Composition,
    styles: std::collections::HashMap<String, Content>,
    id: &str,
    duration: Tick,
    canvas: [u32; 2],
    trace: &mut Handoff,
) -> Option<(NativeGraphic, usize)> {
    let (mut graphic, _) = styled_text(source, styles, id, duration, canvas).or_else(|| titles(source, id, duration, canvas))?;
    let approximate = comp.layers.iter().any(|l| !l.masks.is_empty() && l.matte_omissions().contains(&"approximate_matte_bounds"));
    let rect_preview = comp.layers.iter().any(|l| l.omitted_channels().contains(&"vector_rect_approximate"));
    let vector = comp.layers.iter().any(|l| l.omitted_channels().contains(&"vector_plate"));
    let sampled = comp.layers.iter().any(|l| l.projected_channels().iter().any(|x| x.starts_with("projected_")));
    let missing_matte = comp.layers.iter().any(|l| l.omitted_matte());
    let missing_animation = comp.layers.iter().any(|l| l.omitted_animation());
    let mut instances = std::collections::HashMap::new();
    for l in &comp.layers {
        *instances.entry((l.composition, l.id)).or_insert(0usize) += 1;
    }
    let template = &mut graphic.template;
    let mut order = Vec::new();
    let clock = comp.key_time_ratio();
    let mut plates = 0;
    let colors = palette(&comp.layers);
    let passes = nested::passes(&comp.layers, clock, duration, template.canvas)?;
    for (ordinal, (input, pass)) in comp.layers.into_iter().zip(passes).enumerate().rev() {
        let lookup = |(comp_id, owner, slot, param)| {
            comp.controls
                .iter()
                .find(|(_, t)| (t.composition, t.layer) == (comp_id, owner) && t.channel == Channel::FillSource { effect: slot, parameter: param })
                .map(|(id, _)| id.clone())
        };
        let shadow_id = input.shadow_source().and_then(lookup);
        let fill_id = input.fill_source().and_then(lookup);
        let glow_ids = input.glow_sources().map(|s| s.and_then(lookup));
        if matches!(input.content, Content::Rectangle { .. }) {
            let hints = input.omitted_channels();
            // Treat a measured rectangle or a decoration with a text-driven
            // cutout as part of the recovered title, never the whole backdrop.
            let extended = hints.contains(&"vector_extended_outline");
            let follows_text = hints.contains(&"vector_rect_preview")
                && (hints.contains(&"vector_rect_measured") || input.matte_omissions().contains(&"matte_nested_ink_bounds"));
            let glyph_matte = input.matte_omissions().contains(&"matte_nested_ink_bounds");
            let mid = input.midtone().and_then(|(src, c, w)| Some((lookup(src)?, c, w)));
            let stroke = input.stroke_source().and_then(lookup);
            let overlay = input.overlay_source().and_then(lookup);
            let links = input.ramp_sources().map(|s| s.and_then(lookup));
            if let Some(mut plate) = build_plate(input, clock, duration, colors) {
                nested::install(pass, &mut plate);
                link_shadow(&mut plate, shadow_id);
                mark_plate(&mut plate, plates, extended, follows_text, glyph_matte);
                if let Some(id) = stroke
                    && plate.params.get("stroke").is_some_and(|p| p.value == V::Bool(true))
                {
                    set(&mut plate, "fc_stroke_link", V::Text(id));
                }
                link_ramp(&mut plate, links);
                link_plate_colors(&mut plate, mid, overlay);
                apply_projection_flags(&mut plate, fill_id, false, false, false);
                template.layers.push(plate);
                ensure_uids(&mut template.layers);
                let uid = layer_uid(template.layers.last()?);
                trace.mapped(ordinal, uid);
                order.push(uid);
                plates += 1;
            } else {
                trace.skip(ordinal, "plateBuildRejected");
            }
            continue;
        }
        if !matches!(input.content, Content::Text { .. }) {
            trace.skip(ordinal, "unsupportedContent");
            continue;
        }
        let mut matches = template.controls.iter().filter(|c| {
            c.kind == ControlKind::Text
                && comp
                    .controls
                    .get(&c.id)
                    .is_some_and(|target| target.channel == Channel::Text && (target.composition, target.layer) == (input.composition, input.id))
        });
        let Some(uid) = matches.next().map(|c| c.layer) else {
            trace.skip(ordinal, "missingTextTarget");
            continue;
        };
        if matches.next().is_some() {
            trace.skip(ordinal, "ambiguousTextTarget");
            return None;
        }
        let key = (input.composition, input.id);
        let hints = input.omitted_channels();
        let sibling_width =
            ["scale_rect_other_text", "scale_rect_width", "scale_rect_division"].iter().all(|v| hints.contains(v)) && hints.contains(&"position_rect_height");
        let matte_lost = input.omitted_matte();
        let estimated_group = input.masks.len() > 1
            && (input.matte_omissions().contains(&"approximate_matte_bounds") || input.matte_omissions().contains(&"matte_group_transform_projected"));
        let text_matte = input.masks.len() == 1 && input.matte_omissions().iter().any(|x| matches!(*x, "matte_parent_text" | "size_expression"));
        let fixed_rotation = input.rotations.is_empty();
        let repeated = instances[&key] > 1;
        let Some(mut native) = build(input, clock, duration) else {
            trace.skip(ordinal, "textBuildRejected");
            if repeated {
                return None;
            }
            continue;
        };
        nested::install(pass, &mut native);
        link_shadow(&mut native, shadow_id);
        let fixed_opacity = !native.params.get("opacity")?.is_animated();
        link_glow(&mut native, glow_ids);
        apply_projection_flags(&mut native, fill_id, sibling_width, estimated_group, text_matte);
        let layer = template.layers.iter_mut().find(|l| layer_uid(l) == uid)?;
        if repeated || native.params.get("position")?.is_animated() {
            // A generated delta translates all copies without replacing authored keys.
            set(&mut native, "fc_native_offset", V::Vec2(Vec2::new(0., 0.)));
            for c in template.controls.iter_mut().filter(|c| c.layer == uid && c.param == "position") {
                c.param = "fc_native_offset".into();
                c.name.push_str(" offset");
            }
        }
        if repeated {
            if instances[&key] > 16 {
                trace.skip(ordinal, "instanceLimit");
                return None;
            }
            // One source can appear under several different parent transforms.
            // Keep those transforms independent, with a common text/style edit.
            set(&mut native, "fc_text_instance", V::Text(format!("{}:{}", key.0, key.1)));
            if matte_lost {
                set(&mut native, "fc_matte_lost", V::Bool(true));
            }
            if let Some(size) = native.params.get("size").cloned() {
                native.params.insert("fc_instance_size".into(), size);
            }
            if order.contains(&uid) {
                native.params.insert("text".into(), layer.params.get("text")?.clone());
                template.layers.push(native);
                ensure_uids(&mut template.layers);
                let uid = layer_uid(template.layers.last()?);
                trace.mapped(ordinal, uid);
                order.push(uid);
                continue;
            }
        }
        native.params.insert("text".into(), layer.params.remove("text")?);
        layer.params = native.params;
        if !repeated {
            bind_partial(source, &comp.controls, layer, &mut template.controls, key, fixed_rotation, fixed_opacity);
        }
        trace.mapped(ordinal, uid);
        order.push(uid);
    }
    if order.len() == plates {
        return None;
    }
    template.layers.sort_by_key(|l| order.iter().position(|&uid| uid == layer_uid(l)).unwrap_or(order.len()));
    let (source_glow, path_warnings) = partial_controls(template, source, rect_preview)?;
    inherit_composition_transfer(&mut template.layers);
    keep_preview_behind_text(&mut template.layers);
    template.validate().ok()?;
    let count = order.len() - plates;
    graphic.warnings = vec![format!(
        "Text only. Recovered motion or placement for {count} of {} text layers. Unsupported animation, masks, effects and media are omitted.",
        template.layers.len()
    )];
    if plates > 0 {
        graphic.warnings = vec![format!(
            "Partial graphic. Recovered {count} text layers and {plates} shape layers. Unsupported animation, masks, effects and media are omitted."
        )];
    }
    graphic.warnings.extend(path_warnings);
    appearance_warnings(template, &mut graphic.warnings, source_glow, vector);
    if approximate {
        graphic.warnings.push("Some matte boundaries are estimated. Text-dependent rectangles may expand to fit edits.".into());
    }
    let static_only = template.layers.iter().all(|l| !l.is_animated());
    if static_only && missing_animation {
        graphic.warnings.push("Only static text placement was recovered. Original animation is unavailable.".into());
    } else if sampled {
        graphic
            .warnings
            .push("FilmCraft sampled supported formulas into native keyframes. Text measurements use stored defaults and may differ after edits.".into());
    }
    if missing_matte {
        graphic.warnings.push("A track matte could not be rendered. Some content may be visible outside the original boundary.".into());
    }
    if missing_animation && !static_only {
        graphic.warnings.push("Only supported animation channels were imported.".into());
    }
    Some((graphic, count))
}

/// Without a safe composition transform, recover type attributes alone.
pub(super) fn styled_text(
    source: &Template,
    mut styles: std::collections::HashMap<String, Content>,
    id: &str,
    duration: Tick,
    canvas: [u32; 2],
) -> Option<(NativeGraphic, usize)> {
    let (mut graphic, _) = titles(source, id, duration, canvas)?;
    let template = &mut graphic.template;
    let mut count = 0;
    for c in template.controls.iter().filter(|c| c.kind == ControlKind::Text) {
        let Some(Content::Text { face, size, fill, .. }) = styles.remove(&c.id) else { continue };
        let layer = template.layers.iter_mut().find(|l| layer_uid(l) == c.layer)?;
        set(layer, "font", V::Text(face));
        set(layer, "size", V::Float(size));
        set(layer, "fill_color", V::Color(fill));
        count += 1;
    }
    if count == 0 {
        return None;
    }
    template.validate().ok()?;
    graphic.warnings = vec![format!(
        "Text only. Recovered {count} of {} text styles. Layout is approximate. Animation, masks, effects and media are unavailable.",
        template.layers.len()
    )];
    Some((graphic, count))
}

/// Expose a single host-confirmed point as an approximate group offset on
/// recovered titles. Preserve authored keys and the original coordinate space
/// so initial placement has zero displacement at every sequence resolution.
pub(super) fn bind_text_position(source: &Template, confirmed_id: &str, graphic: &mut NativeGraphic) -> Option<()> {
    let mut points = source.items.iter().filter(|i| !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Pair(_), .. }));
    let item = points.next()?;
    if item.id != confirmed_id || points.next().is_some() {
        return None;
    }
    let Role::Editable { default: DefaultValue::Pair(xy), .. } = item.role else { return None };
    attach_group_point(source, item, graphic, xy, false)
}

/// A recovered group is only a placement estimate. A verified numeric point
/// supplies its origin. Without that origin, expose a clearly marked delta,
/// never an invented absolute value or a claim of a verified source target.
/// Return true for relative coordinates. Leave the reader's report intact.
pub(super) fn bind_title_position(source: &Template, graphic: &mut NativeGraphic, published_point: Option<(&str, [f64; 2])>) -> Option<bool> {
    let unique = |name: &str| {
        let mut matches = source.items.iter().filter(|i| !i.hidden && i.label.trim().eq_ignore_ascii_case(name));
        let item = matches.next()?;
        matches.next().is_none().then_some(item)
    };
    let item = unique("title position")?;
    let scale = unique("title scale")?;
    if !matches!(scale.role, Role::Editable { default: DefaultValue::Slider { value,.. }, .. } if value.is_finite() && value > 0.)
        || source.items.iter().any(|other| !other.hidden && other.id != item.id && matches!(other.role, Role::Editable { default: DefaultValue::Pair(_), .. }))
    {
        return None;
    }
    let (origin, relative) = match (&item.role, published_point) {
        (Role::Unknown, Some((id, xy))) if id == item.id => (xy, false),
        (Role::Editable { default: DefaultValue::Pair(pair), .. }, Some((id, xy))) if id == item.id && *pair == xy => (xy, false),
        (Role::Unknown, None) => ([0., 0.], true),
        _ => return None,
    };
    attach_group_point(source, item, graphic, origin, relative)?;
    Some(relative)
}

fn attach_group_point(source: &Template, item: &craft_mogrt::Item, graphic: &mut NativeGraphic, [x, y]: [f64; 2], relative: bool) -> Option<()> {
    let template = &mut graphic.template;
    if source.kind != craft_mogrt::Kind::AfterEffects
        || item.id.trim().is_empty()
        || template.canvas.contains(&0)
        || template
            .layers
            .iter()
            .any(|l| !matches!(l.effect.as_str(), graphic::TEXT_LAYER | graphic::SHAPE_LAYER) || l.params.contains_key("fc_text_group_position"))
        || template.controls.iter().any(|c| c.id == item.id)
        || item.label.trim().is_empty()
        || source.items.iter().filter(|i| i.id == item.id || i.label == item.label).count() != 1
    {
        return None;
    }
    if !(x.abs() <= 100_000. && y.abs() <= 100_000.) {
        return None;
    }
    let first = template.layers.iter_mut().find(|l| l.effect == graphic::TEXT_LAYER)?;
    let uid = layer_uid(first);
    if uid == 0 || first.params.contains_key("fc_text_group_origin") || first.params.contains_key("fc_text_group_canvas") {
        return None;
    }
    let [w, h] = template.canvas.map(f64::from);
    let point = Vec2::new(x, y);
    set(first, "fc_text_group_position", V::Vec2(point));
    set(first, "fc_text_group_origin", V::Vec2(point));
    set(first, "fc_text_group_canvas", V::Vec2(Vec2::new(w, h)));
    template.controls.push(TemplateControl {
        id: item.id.clone(),
        name: if relative { format!("{} (relative offset)", item.label) } else { item.label.clone() },
        kind: ControlKind::Position,
        layer: uid,
        param: "fc_text_group_position".into(),
        ..Default::default()
    });
    Some(())
}

/// A live title has a single control carrier, never a poster or preview movie.
/// Real controls remain on this clip after a rendered source is linked.
pub(in crate::graphic_templates) fn live(source: &Template, id: &str, duration: Tick, canvas: [u32; 2]) -> Option<NativeGraphic> {
    let premiere = source.kind == craft_mogrt::Kind::Premiere;
    if (!premiere && !matches!(source.project, Some(craft_mogrt::Project::Aep { .. })))
        || duration <= Tick::ZERO
        || duration.seconds() > 600.
        || source.items.len() > 512
    {
        return None;
    }
    let mut layer = graphic::new_text_layer("", Vec2::new(0., 0.), 32.);
    set(&mut layer, if premiere { "fc_live_pp" } else { "fc_live_ae" }, V::Bool(true));
    let mut layers = vec![layer];
    ensure_uids(&mut layers);
    let l = layers.first_mut()?;
    let mut controls = Vec::new();
    for (i, item) in source.items.iter().enumerate() {
        if item.hidden {
            continue;
        }
        let Role::Editable { default, .. } = &item.role else { continue };
        let (kind, value) = match default {
            DefaultValue::Text(s) => (ControlKind::Text, V::Text(s.clone())),
            DefaultValue::Rgba(c) => (ControlKind::Color, V::Color(c.map(|x| x as f32))),
            DefaultValue::Slider { value, .. } => (ControlKind::Slider, V::Float(*value)),
            DefaultValue::Checkbox(b) => (ControlKind::Checkbox, V::Bool(*b)),
            DefaultValue::Pair([x, y]) => (ControlKind::Position, V::Vec2(Vec2::new(*x, *y))),
            _ => continue,
        };
        let (min, max) = match default {
            DefaultValue::Slider { min, max, .. } => (*min, *max),
            _ => (None, None),
        };
        let param = format!("fc_live_{i}");
        set(l, &param, value);
        let mut name = item.label.clone();
        if source.items.iter().filter(|v| v.label == item.label).count() > 1 {
            if let Some(parent) = item.group_id.as_ref().and_then(|id| source.items.iter().find(|v| v.id == *id)) {
                name = format!("{} · {name}", parent.label);
            } else if let Some(parent) = source.items[..i].iter().rev().find(|v| matches!(v.role, Role::Editable { default: DefaultValue::Text(_), .. })) {
                name = format!("{} · {name}", parent.label);
            } else {
                name = format!("{name} ({})", i + 1)
            }
        }
        controls.push(TemplateControl { id: item.id.clone(), name, kind, layer: layer_uid(l), param, min, max });
    }
    let template = GraphicsTemplate { id: id.into(), name: source.name.clone(), canvas, duration, layers, controls, ..Default::default() };
    template.validate().ok()?;
    Some(NativeGraphic {
        template,
        warnings: if premiere {
            vec!["Premiere Pro renders this title. Keep the private render session open while editing.".into()]
        } else {
            vec!["After Effects renders this title in the background. Unrecognized properties keep their authored values.".into()]
        },
    })
}

/// Keep original text editable and change only FilmCraft's display style.
/// A generated switch never borrows a published checkbox's ID or default.
pub(super) fn case_controls(source: &Template, graphic: &mut NativeGraphic, projected: &std::collections::HashMap<String, &str>) -> bool {
    let mut t = graphic.template.clone();
    let mut ids = ControlIds::new(source);
    ids.0.extend(t.controls.iter().map(|c| c.id.clone()));
    let before = t.controls.len();
    for item in source.items.iter().filter(|i| !i.hidden) {
        let enabled = match projected.get(&item.id).copied() {
            Some("controller_uppercase") => true,
            Some("controller_uppercase_expression") => false,
            _ => continue,
        };
        let Some(uid) = t.controls.iter().find(|c| c.id == item.id && c.kind == ControlKind::Text).map(|c| c.layer) else { continue };
        if t.controls.iter().any(|c| c.layer == uid && c.param == "caps") {
            continue;
        }
        let Some(index) = t.layers.iter().position(|l| layer_uid(l) == uid && l.effect == graphic::TEXT_LAYER) else { continue };
        for copy in crate::graphic_templates::text_instances(&t.layers, index, "caps") {
            set(&mut t.layers[copy], "caps", V::Choice(u32::from(enabled)));
        }
        ids.extra(&mut t.controls, item, &t.layers[index], "caps", "Uppercase", ControlKind::Checkbox);
    }
    if t.controls.len() == before || t.validate().is_err() {
        return false;
    }
    graphic.template = t;
    true
}

// Editor-only recovery for published controls on partial native graphics.
// Keep this separate from verified paths in the reader. Require the public
// type, unambiguous label and a compatible recovered feature.
// Record accepted source ordinals, including switches rebound in place.
pub(super) fn estimated_controls(source: &Template, template: &mut GraphicsTemplate) -> Vec<u32> {
    let mut t = template.clone();
    let Some(primary) = t.layers.iter().position(|l| l.effect == graphic::TEXT_LAYER) else { return Vec::new() };
    let artwork = t.layers.iter().any(|l| l.effect == graphic::SHAPE_LAYER);
    let grouped = t.layers.iter().any(|l| l.params.contains_key("fc_text_group_position"));
    let pass = t.layers.iter().filter(|l| l.params.contains_key("fc_fill_link") && l.effect == graphic::TEXT_LAYER).count() >= 3;
    let mut changed = Vec::new();
    let mut last_text = None;
    for item in source.items.iter().filter(|i| !i.hidden) {
        let Role::Editable { default, .. } = &item.role else { continue };
        if matches!(default, DefaultValue::Text(_)) {
            last_text = Some(item);
            continue;
        }
        if t.controls.iter().any(|c| c.id == item.id) {
            continue;
        }
        let label = item.label.trim().to_ascii_lowercase();
        if label == "force uppercase" {
            let DefaultValue::Checkbox(on) = default else { continue };
            let Some(text) = last_text.take().filter(|v| v.group_id == item.group_id) else { continue };
            let Some(uid) = t.controls.iter().find(|c| c.id == text.id && c.kind == ControlKind::Text).map(|c| c.layer) else { continue };
            let Some(index) = t.layers.iter().position(|l| layer_uid(l) == uid) else { continue };
            let Some(c) = t.controls.iter_mut().find(|c| c.layer == uid && c.param == "caps" && c.kind == ControlKind::Checkbox) else { continue };
            c.id = item.id.clone();
            c.name = format!("{} · {}", text.label, item.label);
            for i in crate::graphic_templates::text_instances(&t.layers, index, "caps") {
                set(&mut t.layers[i], "caps", V::Choice(u32::from(*on)));
                set(&mut t.layers[i], "fc_case_switch", V::Bool(true));
            }
            changed.push(item.source_index);
            continue;
        }
        if source.items.iter().filter(|i| !i.hidden && i.label.trim().eq_ignore_ascii_case(&label)).count() != 1 {
            continue;
        }
        let key = match label.as_str() {
            "horizontal flip" if artwork => "fc_art_flip_x",
            "vertical flip" if artwork => "fc_art_flip_y",
            "ca on/off" if pass && grouped => "fc_chromatic",
            "title scale" if grouped => "fc_title_zoom",
            "animation speed" if t.layers.iter().any(|l| l.params.values().any(Param::is_animated)) => "fc_animation_rate",
            "direction angle"
                if artwork && t.layers.iter().any(|l| l.effect == graphic::SHAPE_LAYER && l.params.get("position").is_some_and(Param::is_animated)) =>
            {
                "fc_motion_angle"
            }
            _ => continue,
        };
        let layer = &mut t.layers[primary];
        if layer.params.contains_key(key) {
            continue;
        }
        let (kind, value, min, max) = match default {
            DefaultValue::Checkbox(b) if matches!(key, "fc_art_flip_x" | "fc_art_flip_y" | "fc_chromatic") => (ControlKind::Checkbox, V::Bool(*b), None, None),
            DefaultValue::Slider { value, min, max }
                if matches!(key, "fc_title_zoom" | "fc_animation_rate" | "fc_motion_angle") && (key == "fc_motion_angle" || *value > 0.) =>
            {
                (ControlKind::Slider, V::Float(*value), *min, *max)
            }
            _ => continue,
        };
        if key == "fc_animation_rate" {
            set(layer, "fc_clock_end", V::Float(t.duration.0 as f64));
        }
        set(layer, &format!("{key}_base"), value.clone());
        set(layer, key, value);
        t.controls.push(TemplateControl { id: item.id.clone(), name: item.label.clone(), kind, layer: layer_uid(layer), param: key.into(), min, max });
        changed.push(item.source_index);
    }
    if changed.is_empty() || t.validate().is_err() {
        return Vec::new();
    }
    *template = t;
    changed
}

fn bind_opacity_switches(template: &mut GraphicsTemplate, source: &Template) -> Option<bool> {
    let mut switched = false;
    for item in &source.items {
        let Role::Editable { default: DefaultValue::Checkbox(b), .. } = item.role else { continue };
        let key = format!("fc_requires_{}", item.id);
        if !template.layers.iter().any(|l| l.params.contains_key(&key)) {
            continue;
        }
        let carrier = template.layers.first_mut()?;
        let param = format!("fc_switch_{}", item.id);
        set(carrier, &param, V::Bool(b));
        template.controls.push(TemplateControl {
            id: item.id.clone(),
            name: item.label.clone(),
            layer: layer_uid(carrier),
            param,
            kind: ControlKind::Checkbox,
            ..Default::default()
        });
        switched = true;
    }
    Some(switched)
}

// Approximate an unlinked alternate plate only when both switch states
// repeat a midtone on sibling outlines. Prefer a unique named main/highlight pair.
fn alternate_plate(template: &mut GraphicsTemplate, source: &Template) -> bool {
    let mut changed = false;
    for item in &source.items {
        if !matches!(item.role, Role::Editable { default: DefaultValue::Checkbox(_), .. }) {
            continue;
        }
        let key = format!("fc_requires_{}", item.id);
        let mut palette = std::collections::BTreeSet::new();
        let mut seen = [0; 2];
        let mut free = Vec::new();
        for (i, l) in template.layers.iter().enumerate() {
            let p = &l.params;
            let Some(V::Bool(on)) = p.get(&key).map(|p| &p.value) else {
                continue;
            };
            if !p.contains_key("fc_vector_outline") || p.get("stroke").is_none_or(|p| p.value != V::Bool(true)) {
                continue;
            }
            if let Some(V::Text(mid)) = p.get("fc_mid_link").map(|p| &p.value) {
                let edge = p.get("fc_stroke_link").and_then(|p| match &p.value {
                    V::Text(id) => Some(id.clone()),
                    _ => None,
                });
                palette.insert((mid.clone(), edge));
                seen[usize::from(*on)] += 1;
            } else if !p.contains_key("fc_path_stops")
                && !super::super::COLOR_LINKS.iter().any(|(k, _)| p.contains_key(*k))
                && p.keys().filter(|k| k.starts_with("fc_requires_")).count() == 1
                && ["fill_color", "stroke_color"].iter().all(|k| p.get(*k).and_then(|v| v.value.as_color()).is_some_and(|c| c[3] == 1.))
            {
                free.push(i);
            }
        }
        let [i] = free.as_slice() else {
            continue;
        };
        if seen.iter().any(|n| *n < 2) {
            continue;
        }
        let mut choices = Vec::new();
        for (mid, stroke) in &palette {
            let Some(base) = source.items.iter().find(|v| v.id == *mid) else {
                continue;
            };
            let name = base.label.to_ascii_lowercase();
            if let Some(suffix) = name.strip_prefix("main ").or_else(|| name.strip_prefix("highlight "))
                && suffix.ends_with(" color")
            {
                let highlight = name.starts_with("highlight ");
                let target = if highlight { format!("main {suffix}") } else { format!("highlight {suffix}") };
                for peer in source.items.iter().filter(|v| !v.hidden && v.label.eq_ignore_ascii_case(&target)) {
                    choices.push(if highlight { (peer.id.clone(), mid.clone()) } else { (mid.clone(), peer.id.clone()) });
                }
            } else if palette.len() == 1
                && let Some(id) = stroke
                && id != mid
            {
                choices.push((mid.clone(), id.clone()));
            }
        }
        choices.sort();
        choices.dedup();
        if choices.len() != 1 {
            continue;
        }
        let (mid, edge) = choices.remove(0);
        let color = |id: &str| {
            source.items.iter().find(|c| c.id == id && !c.hidden).and_then(|c| match c.role {
                Role::Editable { default: DefaultValue::Rgba(v), .. } => Some(v.map(|x| x as f32)),
                _ => None,
            })
        };
        let (Some(fill), Some(stroke)) = (color(&mid), color(&edge)) else {
            continue;
        };
        let l = &mut template.layers[*i];
        set(l, "fc_fill_link", V::Text(mid));
        set(l, "fill_color", V::Color(fill));
        set(l, "fc_stroke_link", V::Text(edge));
        set(l, "stroke_color", V::Color(stroke));
        set(l, "fc_badge_face", V::Bool(true));
        let carrier = layer_uid(l);
        mark_badge(template, source, &key);
        if template.layers.iter().any(|l| l.params.contains_key("fc_extended_outline")) {
            for layer in template.layers.iter_mut().filter(|l| l.params.contains_key("fc_panel_preview")) {
                set(layer, "fc_source_faces", V::Bool(false));
            }
            template.controls.push(TemplateControl {
                id: "filmcraft.sourceFaces".into(),
                name: "Use source beam contours".into(),
                layer: carrier,
                param: "fc_source_faces".into(),
                kind: ControlKind::Checkbox,
                ..Default::default()
            });
        }
        template.controls.push(TemplateControl {
            id: format!("filmcraft.badge.{carrier}"),
            name: "Preview end caps, shadow and backdrop lighting".into(),
            layer: carrier,
            param: "fc_panel_preview".into(),
            kind: ControlKind::Checkbox,
            ..Default::default()
        });
        changed = true;
    }
    changed
}

fn mark_badge(template: &mut GraphicsTemplate, source: &Template, key: &str) {
    for layer in &mut template.layers {
        if layer.params.contains_key(key) && layer.params.contains_key("fc_mid_link") && layer.params.contains_key("fc_vector_outline") {
            set(layer, "fc_badge_end", V::Bool(true));
        }
        if graphic::is_layer(layer) {
            set(layer, "fc_panel_preview", V::Bool(true));
        }
    }
    if let Some(l) = template.layers.iter_mut().find(|l| l.params.contains_key("fc_badge_face")) {
        // Carry the source clock as a regular animated parameter so frame
        // sharing cannot treat a moving entrance as a held image.
        let mut clock = Param::new(V::Float(0.));
        clock.put_keyframe(Tick::ZERO, V::Float(0.));
        clock.put_keyframe(Tick((template.duration.0 / 2).max(1)), V::Float(50.));
        l.params.insert("fc_badge_clock".into(), clock.clone());
        let uid = layer_uid(l);
        for (param, name, value, max) in
            [("fc_badge_open", "Estimated plate opening (%)", 30., 50.), ("fc_badge_light", "Estimated backdrop light (%)", 100., 150.)]
        {
            set(l, param, V::Float(value));
            template.controls.push(TemplateControl {
                id: format!("filmcraft.panel.{uid}.{param}"),
                name: name.into(),
                layer: uid,
                param: param.into(),
                kind: ControlKind::Slider,
                min: Some(0.),
                max: Some(max),
            });
        }
        for l in &mut template.layers {
            if l.effect == graphic::TEXT_LAYER {
                l.params.insert("fc_reveal_clock".into(), clock.clone());
                set(l, "fc_badge_open", V::Float(30.));
            }
            if l.params.contains_key("fc_gradient_radius") {
                l.params.insert("fc_light_clock".into(), clock.clone());
                set(l, "fc_badge_open", V::Float(30.));
                set(l, "fc_badge_light", V::Float(100.));
            }
        }
    }
    let mut colors = source.items.iter().filter(|i| !i.hidden && i.label.trim().eq_ignore_ascii_case("Main Color"));
    if let Some(item) = colors.next()
        && colors.next().is_none()
        && let Role::Editable { default: DefaultValue::Rgba(c), .. } = item.role
    {
        for l in &mut template.layers {
            if let Some((_, param)) = super::super::COLOR_LINKS.iter().find(|(k, _)| l.params.get(*k).is_some_and(|p| p.value == V::Text(item.id.clone()))) {
                set(l, "fc_panel_base", V::Color(c.map(|v| v as f32)));
                set(l, "fc_panel_param", V::Text((*param).into()));
                break;
            }
        }
        // Link unassigned painted panels to the swatch for the optional
        // shade estimate, without overriding any authored fill controls.
        for l in &mut template.layers {
            if l.params.contains_key("fc_vector_outline") && !l.params.contains_key("fc_fill_link") && !l.params.contains_key("fc_badge_end") {
                set(l, "fc_shade_link", V::Text(item.id.clone()));
                set(l, "fc_shade_color", V::Color(c.map(|v| v as f32)));
                set(l, "fc_shade_base", V::Color(c.map(|v| v as f32)));
            }
        }
    }
}

// A recovered visibility switch may already own CA. Add the adjustment
// independently of whether the fallback checkbox had to be created.
fn install_character_controls(template: &mut GraphicsTemplate, source: &Template) -> bool {
    let mut targets = template.layers.iter_mut().filter(|l| l.effect == graphic::TEXT_LAYER && l.params.contains_key("fc_char_0_0")).peekable();
    let Some(first) = targets.peek() else {
        return false;
    };
    let uid = layer_uid(first);
    let chromatic = source
        .items
        .iter()
        .any(|i| !i.hidden && i.label.trim().eq_ignore_ascii_case("CA on/off") && matches!(i.role, Role::Editable { default: DefaultValue::Checkbox(_), .. }));
    if !chromatic {
        return false;
    }
    for l in targets {
        set(l, "fc_hold_cells", V::Bool(true));
        if layer_uid(l) == uid {
            set(l, "fc_glitch_spread", V::Float(35.));
        }
    }
    template.controls.push(TemplateControl {
        id: format!("filmcraft.glitch.spread.{uid}"),
        name: "Estimated glitch separation (%)".into(),
        layer: uid,
        param: "fc_glitch_spread".into(),
        kind: ControlKind::Slider,
        min: Some(0.),
        max: Some(200.),
    });
    template.controls.push(TemplateControl {
        id: format!("filmcraft.glitch.spacing.{uid}"),
        name: "Keep character spacing during scramble".into(),
        layer: uid,
        param: "fc_hold_cells".into(),
        kind: ControlKind::Checkbox,
        ..Default::default()
    });
    true
}

fn partial_controls(template: &mut GraphicsTemplate, source: &Template, rect_preview: bool) -> Option<(bool, Vec<String>)> {
    let mut path_warnings = Vec::new();
    if bind_opacity_switches(template, source)? {
        path_warnings.push("Binary layer visibility follows the published checkbox. Other uses of the same switch may differ.".into());
    }
    for (i, l) in template.layers.iter().filter(|l| l.params.contains_key("fc_shadow_preview")).enumerate() {
        let uid = layer_uid(l);
        if i == 0 {
            path_warnings.push("Text shadow previews may differ where styles and effects overlap.".into());
        }
        if !template.controls.iter().any(|c| c.layer == uid && c.param == "shadow_opacity") {
            template.controls.push(TemplateControl {
                id: format!("filmcraft.shadow.{uid}"),
                name: format!("Text {} · Shadow opacity (%)", i + 1),
                layer: uid,
                param: "shadow_opacity".into(),
                kind: ControlKind::Slider,
                min: Some(0.),
                max: Some(100.),
            });
        }
    }
    if let Some(layer) = template.layers.iter().find(|l| l.params.contains_key("fc_rebased_strips")) {
        if template.layers.iter().any(|l| l.params.contains_key("fc_inner_subtractors")) {
            path_warnings.push("Moving cutouts use estimated matte timing and placement. Use the matte timing preview switch to compare coverage.".into());
        }
        template.controls.push(TemplateControl {
            id: "filmcraft.rebased.strips".into(),
            name: "Preview shapes with estimated matte timing".into(),
            layer: layer_uid(layer),
            param: "fc_rebased_strips".into(),
            kind: ControlKind::Checkbox,
            min: None,
            max: None,
        });
    }
    for (i, l) in template.layers.iter().filter(|l| l.params.contains_key("fc_radial_color")).enumerate() {
        let uid = layer_uid(l);
        if i == 0 {
            path_warnings.push("Radial shadow projection and softness are estimated. If the render mode is missing, enable the shadow to preview it.".into());
        }
        template.controls.push(TemplateControl {
            id: format!("filmcraft.radial.enable.{uid}"),
            name: format!("Radial shadow {} · Enable", i + 1),
            layer: uid,
            param: "fc_radial_enabled".into(),
            kind: ControlKind::Checkbox,
            min: None,
            max: None,
        });
        for (param, label, upper) in
            [("fc_radial_opacity", "opacity (%)", 100.), ("fc_radial_distance", "projection", 1000.), ("fc_radial_softness", "softness", 1000.)]
        {
            template.controls.push(TemplateControl {
                id: format!("filmcraft.{param}.{uid}"),
                name: format!("Radial shadow {} · {label}", i + 1),
                layer: uid,
                param: param.into(),
                kind: ControlKind::Slider,
                min: Some(0.),
                max: Some(upper),
            });
        }
    }
    let source_glow = bind_glow_preview(template);

    artwork_controls(template, rect_preview, &mut path_warnings);
    shape_preview(template, &mut path_warnings);
    path_controls(template, &mut path_warnings);
    // Publish one color field per controller after generating the fallback
    // controls. Otherwise a second alias can overwrite edits on reapply.
    if alternate_plate(template, source) {
        path_warnings.push("Plate opening, alternate colors, end caps, shadows and backdrop lighting are estimated. Turn off the end cap preview to keep the recovered geometry and lighting.".into());
    }
    bind_fills(source, template);
    if install_character_controls(template, source) {
        path_warnings.push("Character spacing and chromatic separation are native approximations during substitution.".into());
    }
    if corners::install(template, source) {
        if corners::bind_bands(template)
            && let Some(owner) = template.layers.iter_mut().find(|l| l.params.contains_key("fc_glitch_spread"))
        {
            let uid = layer_uid(owner);
            set(owner, "fc_diagonal_shift", V::Float(50.));
            template.controls.push(TemplateControl {
                id: format!("filmcraft.glitch.diagonal.{uid}"),
                name: "Estimated diagonal shift (px)".into(),
                layer: uid,
                param: "fc_diagonal_shift".into(),
                kind: ControlKind::Slider,
                min: Some(0.),
                max: Some(200.),
            });
            path_warnings.push("Diagonal displacement is estimated from the moving cutouts. Set the shift to zero to disable it.".into());
        }
        path_warnings.push("Corner squares are estimated from the visible title bounds. Turn off the square preview to see only recovered artwork.".into());
    }
    for (i, layer) in template.layers.iter().filter(|l| l.params.contains_key("fc_gradient_amount")).enumerate() {
        let uid = layer_uid(layer);
        template.controls.push(TemplateControl {
            id: format!("filmcraft.ramp.{uid}"),
            name: format!("Text {} · Gradient overlay (%)", i + 1),
            kind: ControlKind::Slider,
            layer: uid,
            param: "fc_gradient_amount".into(),
            min: Some(0.),
            max: Some(100.),
        });
        if i == 0 {
            path_warnings.push("A gradient overlay uses the current text bounds. Lower its opacity to reveal the editable text color.".into());
        }
    }
    accent_controls(template, &mut path_warnings);

    Some((source_glow, path_warnings))
}
