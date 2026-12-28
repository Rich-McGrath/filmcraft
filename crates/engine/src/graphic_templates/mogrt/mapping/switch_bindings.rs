//! Bind verified checkbox expressions to their text or transform targets.
//! Map every split shape or AV instance atomically for each axis.
use super::{ControlKind, DefaultValue, GraphicsTemplate, Role, Template, V, graphic, layer_uid, set};
use craft_mogrt::composition::SwitchBinding;

pub(in crate::graphic_templates::mogrt) fn bind_switches(
    source: &Template,
    template: &mut GraphicsTemplate,
    bindings: &[SwitchBinding],
    members: &[Vec<usize>],
    trace: &super::Handoff,
) -> (Vec<u32>, serde_json::Value) {
    let mut bound = apply(source, template, bindings);
    let mut details = serde_json::json!(bindings);
    let mut attempted = std::collections::HashSet::new();
    // Follow the public source order. A single checkbox can fan out to
    // several distinct precomposition instances with independent pivots.
    for item in source.items.iter().filter(|i| !i.hidden) {
        let index = item.source_index;
        if !bindings.iter().any(|b| b.switch == Some(index) && matches!(b.syntax, "root_width" | "root_height")) || !attempted.insert(index) {
            continue;
        }
        let status = match bind_axis(item, template, bindings, members, trace) {
            Ok(()) => {
                bound.push(index);
                "bound_instance"
            }
            Err(reason) => reason,
        };
        for (n, b) in bindings.iter().enumerate() {
            if b.switch == Some(index) {
                details[n]["placement"] = serde_json::json!(status)
            }
        }
    }
    (bound, details)
}

fn local_member(layer: &mut super::EffectInstance, id: u64, key: &str, local: [[f64; 2]; 2]) -> Result<(), &'static str> {
    let Some(V::Text(path)) = layer.params.get("fc_nested_path").map(|v| &v.value) else { return Err("missing_path") };
    if path.split('/').next().and_then(|v| v.parse::<u64>().ok()) != Some(id) {
        return Err("wrong_outer_instance");
    }
    if !matches!(layer.params.get("fc_nested_motion_0").map(|v|&v.value),Some(V::Text(s)) if !s.is_empty()) {
        return Err("missing_outer_motion");
    }
    if !matches!(layer.params.get("fc_nested_canvas").map(|v|&v.value),Some(V::Vec2(v)) if v.x>0. && v.y>0.) {
        return Err("missing_canvas");
    }
    install(layer, key, local)
}

fn shape_member(layer: &mut super::EffectInstance, key: &str, local: [[f64; 2]; 2]) -> Result<(), &'static str> {
    if layer.effect != graphic::SHAPE_LAYER {
        return Err("wrong_shape_type");
    }
    if layer.params.contains_key("fc_nested_path") {
        return Err("nested_shape");
    }
    if !layer.params.contains_key("fc_base_preview") {
        return Err("missing_shape_geometry");
    }
    install(layer, key, local)?;
    set(layer, "fc_flip_shape", V::Bool(true));
    Ok(())
}

fn install(layer: &mut super::EffectInstance, key: &str, [pivot, size]: [[f64; 2]; 2]) -> Result<(), &'static str> {
    for (name, [x, y]) in [("fc_flip_pivot", pivot), ("fc_flip_size", size)] {
        let value = V::Vec2(super::Vec2::new(x, y));
        if layer.params.get(name).is_some_and(|v| v.value != value) {
            return Err("conflicting_pivots");
        }
        set(layer, name, value)
    }
    set(layer, &format!("{key}_member"), V::Bool(true));
    Ok(())
}

fn bind_axis(
    item: &craft_mogrt::Item,
    t: &mut GraphicsTemplate,
    bindings: &[SwitchBinding],
    members: &[Vec<usize>],
    trace: &super::Handoff,
) -> Result<(), &'static str> {
    let Role::Editable { default: DefaultValue::Checkbox(initial), .. } = item.role else { return Err("wrong_type") };
    if t.controls.iter().any(|c| c.id == item.id) {
        return Err("already_bound");
    }
    let mut next = t.clone();
    let mut axis = None;
    let mut assigned = std::collections::HashSet::new();
    let mut instances = std::collections::HashSet::new();
    for (n, b) in bindings.iter().enumerate().filter(|(_, b)| b.switch == Some(item.source_index)) {
        let key = match b.status {
            "horizontal_scale" => "fc_art_flip_x",
            "vertical_scale" => "fc_art_flip_y",
            _ => return Err("unsupported_recipient"),
        };
        if axis.replace(key).is_some_and(|old| old != key) {
            return Err("conflicting_axes");
        }
        let Some((comp, layer, children)) = &b.target else { return Err("missing_target") };
        if !children.is_empty() {
            return Err("nonlocal_recipient");
        }
        let local = b.local.ok_or("missing_local_pivot")?;
        let id = (u64::from(*comp) << 32) | u64::from(*layer);
        if !instances.insert(id) {
            return Err("duplicate_instance");
        }
        let ordinals = members.get(n).filter(|v| !v.is_empty()).ok_or("empty_coverage")?;
        for &ordinal in ordinals {
            let uid = trace.destination(ordinal).ok_or("missing_mapping")?;
            if !assigned.insert(uid) {
                return Err("duplicate_leaf");
            }
            let dest = next.layers.iter_mut().find(|l| layer_uid(l) == uid).ok_or("missing_leaf")?;
            if b.scope == "shape_effect" { shape_member(dest, key, local)? } else { local_member(dest, id, key, local)? }
        }
    }
    let key = axis.ok_or("no_axis")?;
    if next.layers.iter().any(|l| l.params.contains_key(key)) {
        return Err("occupied_axis");
    }
    let owner = next.layers.iter_mut().find(|l| l.effect == graphic::TEXT_LAYER).ok_or("no_carrier")?;
    set(owner, key, V::Bool(initial));
    set(owner, &format!("{key}_base"), V::Bool(initial));
    set(owner, &format!("{key}_scoped"), V::Bool(true));
    next.controls.push(super::TemplateControl {
        id: item.id.clone(),
        name: item.label.clone(),
        kind: ControlKind::Checkbox,
        layer: layer_uid(owner),
        param: key.into(),
        ..Default::default()
    });
    next.validate().map_err(|_| "validation")?;
    *t = next;
    Ok(())
}

fn apply(source: &Template, template: &mut GraphicsTemplate, bindings: &[SwitchBinding]) -> Vec<u32> {
    if !bindings.iter().any(|b| b.status == "uppercase") {
        return Vec::new();
    }
    let mut trial = template.clone();
    let mut accepted = Vec::new();
    for link in bindings {
        if link.status != "uppercase"
            || bindings.iter().filter(|b| b.switch == link.switch).count() != 1
            || bindings.iter().filter(|b| b.text == link.text).count() != 1
        {
            continue;
        }
        let (Some(s), Some(t)) = (link.switch, link.text) else { continue };
        let Some(toggle) = source.items.iter().find(|item| !item.hidden && item.source_index == s) else { continue };
        let Some(text) = source
            .items
            .iter()
            .find(|item| !item.hidden && item.source_index == t && matches!(item.role, Role::Editable { default: DefaultValue::Text(_), .. }))
        else {
            continue;
        };
        let Role::Editable { default: DefaultValue::Checkbox(on), .. } = toggle.role else { continue };
        if trial.controls.iter().any(|c| c.id == toggle.id) {
            continue;
        }
        let Some(uid) = trial.controls.iter().find(|c| c.id == text.id && c.kind == ControlKind::Text && c.param == "text").map(|c| c.layer) else { continue };
        let Some(index) = trial.layers.iter().position(|l| layer_uid(l) == uid && l.effect == graphic::TEXT_LAYER) else { continue };
        let mut matches = trial.controls.iter_mut().filter(|c| c.layer == uid && c.kind == ControlKind::Checkbox && c.param == "caps");
        let Some(control) = matches.next() else { continue };
        if matches.next().is_some() || source.items.iter().any(|item| item.id == control.id) {
            continue;
        }
        control.id = toggle.id.clone();
        control.name = format!("{} · {}", text.label, toggle.label);
        for i in crate::graphic_templates::text_instances(&trial.layers, index, "caps") {
            set(&mut trial.layers[i], "caps", V::Choice(u32::from(on)));
            set(&mut trial.layers[i], "fc_case_switch", V::Bool(true));
        }
        accepted.push(s);
    }
    if accepted.is_empty() || trial.validate().is_err() {
        return Vec::new();
    }
    *template = trial;
    accepted
}

#[cfg(test)]
mod tests {
    use super::super::{TICKS_PER_SECOND, Tick, case_controls, titles};
    use super::*;
    use crate::graphic_templates::tests::local_template;
    #[test]
    fn split_root_shapes_receive_the_same_pivot_only_on_their_own_paths() {
        use super::super::Vec2;
        let mut leaf = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(40., 10.), vec![]);
        set(&mut leaf, "fc_base_preview", V::Bool(true));
        let local = [[16., 9.], [320., 180.]];
        let mut leaves = vec![leaf; 4];
        for leaf in &mut leaves[..3] {
            shape_member(leaf, "h", local).unwrap();
            shape_member(leaf, "v", local).unwrap();
            assert_eq!(leaf.params["fc_flip_pivot"].value, V::Vec2(Vec2::new(16., 9.)));
            assert_eq!(leaf.params["fc_flip_size"].value, V::Vec2(Vec2::new(320., 180.)));
            assert_eq!(leaf.params["fc_flip_shape"].value, V::Bool(true));
        }
        set(&mut leaves[3], "fc_nested_path", V::Text("1/9".into()));
        assert!(shape_member(&mut leaves[3], "h", local).is_err());
        assert!(!leaves[3].params.contains_key("fc_flip_pivot"));
    }
    #[test]
    fn local_axis_rejects_sibling_instance_or_conflicting_pivot() {
        use super::super::Vec2;
        let mut layer = graphic::new_text_layer("Member", Vec2::new(0., 0.), 20.);
        set(&mut layer, "fc_nested_path", V::Text("64/7".into()));
        set(&mut layer, "fc_nested_canvas", V::Vec2(Vec2::new(100., 80.)));
        let local = [[50., 35.], [100., 70.]];
        assert!(local_member(&mut layer, 64, "h", local).is_err());
        set(&mut layer, "fc_nested_motion_0", V::Text("motion".into()));
        assert!(local_member(&mut layer, 7, "h", local).is_err());
        assert!(local_member(&mut layer, 64, "h", local).is_ok());
        assert!(local_member(&mut layer, 64, "v", [[25., 35.], local[1]]).is_err());
        assert!(local_member(&mut layer, 64, "v", local).is_ok());
        assert_eq!(layer.params["fc_flip_pivot"].value, V::Vec2(Vec2::new(50., 35.)));
    }
    #[test]
    fn case_link_uses_expression_identity_despite_reordered_unrelated_items() {
        let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
        let mut src = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
        let item = src.items.iter().find(|i| !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Text(_), .. })).unwrap().clone();
        let mut toggle = item.clone();
        toggle.source_index = 900;
        toggle.id = "toggle".into();
        toggle.label = "Display variant".into();
        toggle.role = Role::Editable { default: DefaultValue::Checkbox(true), font: None };
        src.items.insert(0, toggle);
        let (mut g, _) = titles(&src, "demo", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
        assert!(case_controls(&src, &mut g, &[(item.id.clone(), "controller_uppercase_expression")].into()));
        let proof = SwitchBinding {
            text: Some(item.source_index),
            switch: Some(900),
            status: "uppercase",
            syntax: "branch",
            centered: false,
            scope: "none",
            checks: vec![],
            local: None,
            target: None,
        };
        let position = g.template.controls.iter().position(|c| c.param == "caps").unwrap();
        assert!(apply(&src, &mut g.template, &[proof.clone(), proof.clone()]).is_empty());
        assert_eq!(apply(&src, &mut g.template, &[proof]), [900]);
        assert_eq!(g.template.controls[position].id, "toggle");
        assert_eq!(g.template.layers[0].params["caps"].value, V::Choice(1));
    }
}
