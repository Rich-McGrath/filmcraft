//! Opt-in native reconstructions for individually reviewed compositions.
//! Only the profile supplies geometry and bindings. Never load adjacent files
//! from an untrusted package, guess a binding by name or use a poster as video.
use super::{DefaultValue, GraphicsTemplate, NativeGraphic, Project, Role, Session, Template, Tick, user_templates_dir};
use filmcraft_geom::Vec2;
use filmcraft_project::{
    Param, ParamValue as V, graphic,
    gtemplate::{ControlKind, TemplateControl, ensure_uids, layer_uid},
};
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    version: u32,
    package: String,
    position: [f64; 2],
    content: Content,
}

#[derive(Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
enum Content {
    Text { text: String, fill: [f32; 4], shadow: Option<Shadow> },
    Rectangle { size: [f64; 2], fill: [f32; 4], stroke: [f32; 4], width: f64, scale: Vec<(i64, f64)> },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Shadow {
    color: String,
    opacity: String,
    only: String,
    direction: f64,
    distance: f64,
    softness: f64,
}

pub(super) fn resolve(s: &Session, source: &Template, id: &str, duration: Tick, canvas: [u32; 2]) -> Option<NativeGraphic> {
    let Project::Aep { .. } = source.project.as_ref()? else { return None };
    let dir = user_templates_dir(s)?.join("Mappings");
    let path = dir.join(format!("{}.json", id.strip_prefix("mogrt:")?));
    let bytes = s.services.read_file_bounded(path.to_str()?, 32 << 10).ok()?;
    let mapping: Mapping = serde_json::from_slice(&bytes).ok()?;
    if mapping.version != 1 || mapping.package != id || !mapping.position.iter().all(|v| v.abs() <= 100_000.) {
        return None;
    }
    let [x, y] = mapping.position;
    let pos = Vec2::new(x, y);
    let mut bindings = Vec::new();
    let mut layer = match mapping.content {
        Content::Text { text, fill, shadow } => {
            if !fill.iter().all(|v| (0.0..=1.).contains(v)) {
                return None;
            }
            let item = source.items.iter().find(|i| i.id == text && !i.hidden)?;
            let Role::Editable { default: DefaultValue::Text(value), font: Some(font) } = &item.role else { return None };
            let size = font.size_px.filter(|v| (1.0..=2048.).contains(v))?;
            let mut l = graphic::new_text_layer(value, pos, size);
            let mut set = |key: &str, v| {
                l.params.insert(key.into(), Param::new(v));
            };
            set("font", V::Text(font.face.clone()?));
            set("align", V::Choice(1));
            set("fill_color", V::Color(fill));
            bindings.push((text, "text", ControlKind::Text));
            if let Some(sh) = shadow {
                if sh.direction.abs() > 360. || !(0.0..=1000.).contains(&sh.distance) || !(0.0..=1000.).contains(&sh.softness) {
                    return None;
                }
                set("shadow", V::Bool(true));
                set("shadow_angle", V::Float(sh.direction));
                set("shadow_distance", V::Float(sh.distance));
                set("shadow_blur", V::Float(sh.softness));
                bindings.extend([
                    (sh.color, "shadow_color", ControlKind::Color),
                    (sh.opacity, "shadow_opacity", ControlKind::Slider),
                    (sh.only, "shadow_only", ControlKind::Checkbox),
                ]);
            }
            l
        }
        Content::Rectangle { size: [w, h], fill, stroke, width, scale } => {
            if ![w, h].iter().all(|v| (0.01..=16384.).contains(v))
                || !fill.iter().chain(&stroke).all(|v| (0.0..=1.).contains(v))
                || !(0.0..=1000.).contains(&width)
                || scale.is_empty()
                || scale.len() > 256
            {
                return None;
            }
            let mut l = graphic::new_shape_layer(0, pos, Vec2::new(w, h), Vec::new());
            let mut p = Param::new(V::Float(scale[0].1));
            let mut last = -1;
            for (t, v) in scale {
                if t <= last || t >= duration.0 || !(0.0..=1000.).contains(&v) {
                    return None;
                }
                p.put_keyframe(Tick(t), V::Float(v));
                last = t;
            }
            l.params.insert("scale".into(), p);
            for (k, v) in [
                ("fill_color", V::Color(fill)),
                ("stroke", V::Bool(width > 0.)),
                ("stroke_color", V::Color(stroke)),
                ("stroke_width", V::Float(width)),
                ("stroke_type", V::Choice(1)),
            ] {
                l.params.insert(k.into(), Param::new(v));
            }
            l
        }
    };
    ensure_uids(std::slice::from_mut(&mut layer));
    let mut controls = Vec::new();
    for item in source.items.iter().filter(|i| !i.hidden) {
        let Role::Editable { default, .. } = &item.role else {
            if matches!(item.role, Role::Group { .. } | Role::Comment(_)) {
                continue;
            }
            return None;
        };
        let index = bindings.iter().position(|(key, _, _)| key == &item.id)?;
        let (key, param, kind) = bindings.remove(index);
        let mut ctl = TemplateControl { id: key, name: item.label.clone(), kind, layer: layer_uid(&layer), param: param.into(), ..Default::default() };
        let value = match (kind, default) {
            (ControlKind::Text, DefaultValue::Text(t)) => V::Text(t.clone()),
            (ControlKind::Color, DefaultValue::Rgba(c)) => V::Color(c.map(|x| x as f32)),
            (ControlKind::Slider, DefaultValue::Slider { value, min: Some(0.0), max: Some(100.0) }) => {
                ctl.min = Some(0.);
                ctl.max = Some(100.);
                V::Float(*value)
            }
            (ControlKind::Checkbox, DefaultValue::Checkbox(b)) => V::Bool(*b),
            _ => return None,
        };
        layer.params.insert(param.into(), Param::new(value));
        controls.push(ctl);
    }
    if !bindings.is_empty() {
        return None;
    }
    let template = GraphicsTemplate { id: id.into(), name: source.name.clone(), canvas, duration, layers: vec![layer], controls, ..Default::default() };
    template.validate().ok()?;
    Some(NativeGraphic { template, warnings: vec!["Local native reconstruction. Layout, fonts and effects may differ from the original.".into()] })
}
