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
