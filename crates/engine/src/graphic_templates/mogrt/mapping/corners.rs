//! Optional decoration for incomplete repeated-text projections. Never
//! infer a swatch binding from RGB values or a template name.
use super::{ControlKind, DefaultValue, EffectInstance, GraphicsTemplate, Role, Template, TemplateControl, V, Vec2, ensure_uids, graphic, layer_uid, set};

fn repeated(layers: &[EffectInstance]) -> bool {
    let mut seen = std::collections::HashSet::new();
    layers.iter().any(|l| {
        l.effect == graphic::TEXT_LAYER
            && matches!(l.params.get("fc_fill_link").map(|p| &p.value), Some(V::Text(id)) if !id.is_empty())
            && matches!(l.params.get("fc_text_instance").map(|p| &p.value), Some(V::Text(id)) if !id.is_empty() && !seen.insert(id.as_str()))
    })
}

fn existing(l: &EffectInstance, height: u32) -> bool {
    if l.params.contains_key("fc_corner_index") {
        return true;
    }
    if l.effect != graphic::SHAPE_LAYER || !l.enabled || l.params.contains_key("fc_vector_outline") {
        return false;
    }
    let Some(V::Vec2(size)) = l.params.get("size").map(|p| &p.value) else { return false };
    matches!(l.params.get("shape").map(|p| &p.value), Some(V::Choice(0)))
        && size.x.min(size.y) > 0.
        && size.x.max(size.y) <= f64::from(height) * 0.2
        && (size.x - size.y).abs() <= size.y * 0.05
}

pub(super) fn install(template: &mut GraphicsTemplate, source: &Template) -> bool {
    let mut candidates = source.items.iter().filter(|i| !i.hidden && i.label.trim().eq_ignore_ascii_case("Squares Color"));
    let Some(item) = candidates.next() else { return false };
    let Role::Editable { default: DefaultValue::Rgba(color), .. } = &item.role else { return false };
    if candidates.next().is_some()
        || item.id.is_empty()
        || !template.controls.iter().any(|c| c.id == item.id && c.kind == ControlKind::Color)
        || !template.layers.iter().any(|l| matches!(l.params.get("fc_fill_link").map(|p| &p.value), Some(V::Text(id)) if *id == item.id))
        || !repeated(&template.layers)
        || template.layers.iter().any(|l| existing(l, template.canvas[1]))
    {
        return false;
    }
    let mut next = template.clone();
    let start = next.layers.len();
    for i in 0..2 {
        let mut layer = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(1., 1.), vec![]);
        set(&mut layer, "fc_corner_index", V::Choice(i));
        set(&mut layer, "fc_text_group_decoration", V::Bool(true));
        set(&mut layer, "fc_fill_link", V::Text(item.id.clone()));
        set(&mut layer, "fill_color", V::Color(color.map(|v| v as f32)));
        if i == 0 {
            set(&mut layer, "fc_corner_preview", V::Bool(true));
        }
        next.layers.push(layer);
    }
    ensure_uids(&mut next.layers);
    let layer = layer_uid(&next.layers[start]);
    let id = format!("filmcraft.corners.{layer}");
    if source.items.iter().any(|i| i.id == id) {
        return false;
    }
    next.controls.push(TemplateControl {
        id,
        name: "Preview estimated corner squares".into(),
        kind: ControlKind::Checkbox,
        layer,
        param: "fc_corner_preview".into(),
        ..Default::default()
    });
    if next.validate().is_err() {
        return false;
    }
    *template = next;
    true
}

fn link<'a>(l: &'a EffectInstance, key: &str) -> Option<&'a str> {
    match &l.params.get(key)?.value {
        V::Text(s) if !s.is_empty() => Some(s),
        _ => None,
    }
}

// Cutouts precede their outline in each paint pass. The separated color
// passes already share the outline swatch. Only the base pass can inherit
// the ornament swatch. Preserve the imported fill and give the recovered
// matte a separate live link to the stroke in its own pass.
pub(super) fn bind_bands(t: &mut GraphicsTemplate) -> bool {
    let Some(square) = t.layers.iter().find(|l| l.params.contains_key("fc_corner_index")).and_then(|l| link(l, "fc_fill_link")) else { return false };
    let mut pending = Vec::new();
    let mut plan = Vec::new();
    let (mut shared, mut ornament) = (false, false);
    for (i, l) in t.layers.iter().enumerate() {
        if !l.params.contains_key("fc_text_group_decoration") || !l.params.contains_key("fc_vector_outline") {
            continue;
        }
        if l.params.contains_key("fc_inner_subtractors") && l.params.contains_key("fc_rebased_strips") {
            pending.push(i);
            continue;
        }
        let Some(id) = link(l, "fc_stroke_link") else { continue };
        if pending.is_empty() {
            continue;
        }
        let Some(color) = l.params.get("stroke_color").and_then(|v| v.value.as_color()) else { return false };
        if id == square || !t.controls.iter().any(|c| c.kind == ControlKind::Color && c.id == id) {
            return false;
        }
        let fill = link(&t.layers[pending[0]], "fc_fill_link");
        if pending.iter().any(|&j| link(&t.layers[j], "fc_fill_link") != fill) {
            return false;
        }
        if fill == Some(id) {
            shared = true
        } else if fill == Some(square) {
            ornament = true
        } else {
            return false;
        }
        for j in pending.drain(..) {
            plan.push((j, i, id.to_owned(), color));
        }
    }
    if !pending.is_empty() || !shared || !ornament {
        return false;
    }
    // The same swatch may appear under multiple composition instances.
    // Match the ink receiver only in the immediate parent of this frame.
    for (j, frame, id, color) in plan {
        let pass = V::Choice(frame as u32);
        if let Some((parent, _)) = link(&t.layers[frame], "fc_nested_path").and_then(|s| s.rsplit_once('/')) {
            let parent = parent.to_owned();
            for l in &mut t.layers {
                if l.params.contains_key("fc_nested_ink") && link(l, "fc_nested_path") == Some(parent.as_str()) && link(l, "fc_fill_link") == Some(&id) {
                    set(l, "fc_glyph_pass", pass.clone());
                }
            }
        }
        let l = &mut t.layers[j];
        set(l, "fc_glyph_pass", pass);
        set(l, "fc_band_link", V::Text(id));
        set(l, "fc_band_color", V::Color(color));
        set(l, "fc_cutout_band", V::Bool(true));
        set(l, "fc_rebased_strips", V::Bool(true));
    }
    true
}

#[test]
fn corners_require_repeated_linked_text_and_avoid_existing_squares() {
    let mut l = graphic::new_text_layer("A", Vec2::new(0., 0.), 20.);
    set(&mut l, "fc_text_instance", V::Text("row".into()));
    assert!(!repeated(&[l.clone(), l.clone()]));
    set(&mut l, "fc_fill_link", V::Text("color".into()));
    assert!(repeated(&[l.clone(), l]));
    let shape = |w| graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(w, 30.), vec![]);
    assert!(existing(&shape(30.), 1080));
    assert!(!existing(&shape(300.), 1080));
}

#[test]
fn cutouts_need_shared_frame_paint_and_keep_the_square_control_independent() {
    let shape = || graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(1., 1.), vec![]);
    let mut corner = shape();
    set(&mut corner, "fc_corner_index", V::Choice(0));
    set(&mut corner, "fc_fill_link", V::Text("ornament".into()));
    let mut frame = shape();
    set(&mut frame, "fc_vector_outline", V::Bool(true));
    set(&mut frame, "fc_text_group_decoration", V::Bool(true));
    set(&mut frame, "fc_stroke_link", V::Text("line".into()));
    set(&mut frame, "stroke_color", V::Color([1., 0., 0., 1.]));
    let carrier = |id: &str| {
        let mut l = shape();
        set(&mut l, "fc_vector_outline", V::Bool(true));
        set(&mut l, "fc_text_group_decoration", V::Bool(true));
        set(&mut l, "fc_inner_subtractors", V::Choice(1));
        set(&mut l, "fc_rebased_strips", V::Bool(false));
        set(&mut l, "fc_fill_link", V::Text(id.into()));
        l
    };
    let mut t = GraphicsTemplate {
        layers: vec![corner.clone(), carrier("ornament"), frame.clone()],
        controls: vec![TemplateControl { id: "line".into(), kind: ControlKind::Color, ..Default::default() }],
        ..Default::default()
    };
    assert!(!bind_bands(&mut t));
    set(&mut frame, "fc_stroke_link", V::Text("rim".into()));
    t.controls.push(TemplateControl { id: "rim".into(), kind: ControlKind::Color, ..Default::default() });
    t.layers.push(carrier("rim"));
    t.layers.push(frame);
    t.layers.push(carrier("unrelated"));
    let before = t.clone();
    assert!(!bind_bands(&mut t));
    assert_eq!(t, before);
    t.layers.pop();
    set(&mut t.layers[4], "fc_nested_path", V::Text("1/2/3".into()));
    let mut receiver = shape();
    set(&mut receiver, "fc_fill_link", V::Text("rim".into()));
    set(&mut receiver, "fc_nested_ink", V::Bool(true));
    set(&mut receiver, "fc_nested_path", V::Text("1/2".into()));
    t.layers.push(receiver.clone());
    set(&mut receiver, "fc_nested_path", V::Text("1/20".into()));
    t.layers.push(receiver);
    assert!(bind_bands(&mut t));
    assert_eq!(t.layers[3].params["fc_glyph_pass"].value, V::Choice(4));
    assert_eq!(t.layers[5].params["fc_glyph_pass"].value, V::Choice(4));
    assert!(!t.layers[6].params.contains_key("fc_glyph_pass"));
    assert_eq!(t.layers[0], corner);
    assert_eq!(link(&t.layers[1], "fc_fill_link"), Some("ornament"));
    assert_eq!(t.layers[1].params["fc_band_color"].value, V::Color([1., 0., 0., 1.]));
    assert_eq!(t.layers[1].params["fc_rebased_strips"].value, V::Bool(true));
}
