use super::*;
use crate::graphic_templates::tests::local_template;

#[test]
fn binding_audit_tracks_placement_by_identity_without_emitting_private_values() {
    use super::super::binding_diagnostics;
    let Some(bytes) = local_template("02-native-graphic.mogrt") else { return };
    let mut report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    let items = &mut report.template.items;
    items.retain(|i| !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Text(_), .. }));
    let mut caption = items[0].clone();
    caption.id = "private-caption-id".into();
    caption.role = Role::Editable { default: DefaultValue::Text("private-content".into()), font: None };
    caption.source_index = 9;
    let mut second = caption.clone();
    second.source_index = 13;
    second.id = "private-secondary-id".into();
    *items = vec![caption, second];
    let (graphic, _) = titles(&report.template, "test", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    let mut template = graphic.template;
    template.controls.retain(|c| c.id == "private-secondary-id");
    assert!(binding_diagnostics(&report, &template, &[], None, &[]).is_null());
    let issues = ["LegacyVersion".into(), "NativeBlocker:control".into()];
    let audit = binding_diagnostics(&report, &template, &issues, None, &[13]);
    assert!(audit["legacy"].as_bool().unwrap());
    assert!(!audit.to_string().contains("private-"));
    let entries = audit["controls"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["sourceIndex"], 9);
    assert!(entries[0]["placementIndex"].is_null());
    assert_eq!(entries[0]["recovery"], "unplaced");
    assert_eq!(entries[1]["sourceIndex"], 13);
    assert_eq!(entries[1]["placementIndex"], 0);
    assert_eq!(entries[1]["recovery"], "estimatedControl");
}

#[test]
fn shared_text_color_updates_only_matching_shadow_links() {
    let new = || graphic::new_text_layer("Caption", Vec2::new(0., 0.), 20.);
    let mut layers = [new(), new(), new()];
    set(&mut layers[0], "fc_fill_link", V::Text("ink".into()));
    set(&mut layers[0], "fc_radial_link", V::Text("ink".into()));
    set(&mut layers[0], "fc_radial_color", V::Color([1.; 4]));
    set(&mut layers[1], "fc_shadow_link", V::Text("ink".into()));
    set(&mut layers[2], "fc_shadow_link", V::Text("other".into()));
    let targets = crate::graphic_templates::control_targets;
    assert_eq!(targets(&layers, 0, "fill_color"), [(0, "fc_radial_color"), (0, "fill_color"), (1, "shadow_color")]);
    assert_eq!(targets(&layers, 1, "shadow_color"), targets(&layers, 0, "fill_color"));
    assert_eq!(targets(&layers, 2, "shadow_color"), [(2, "shadow_color")]);
}

#[test]
fn composition_transfer_reaches_editable_text_only_with_consistent_evidence() {
    let text = || graphic::new_text_layer("Caption", Vec2::new(0., 0.), 20.);
    let plate = |encoded| {
        let mut layer = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(40., 20.), Vec::new());
        set(&mut layer, "fc_encoded_over", V::Bool(encoded));
        layer
    };
    for encoded in [true, false] {
        let mut layers = [text(), plate(encoded), text()];
        inherit_composition_transfer(&mut layers);
        assert!(layers.iter().all(|layer| layer.params["fc_encoded_over"].value == V::Bool(encoded)));
        assert_eq!(layers[0].params["text"].value, V::Text("Caption".into()));
    }
    let mut repeated = [text(), plate(true)];
    set(&mut repeated[0], "fc_text_instance", V::Text("1:2".into()));
    let mut displaced = repeated.clone();
    set(&mut displaced[0], "fc_glitch_spread", V::Float(35.));
    inherit_composition_transfer(&mut repeated);
    inherit_composition_transfer(&mut displaced);
    assert_eq!(repeated[0].params["fc_encoded_over"].value, V::Bool(true));
    assert!(!displaced[0].params.contains_key("fc_encoded_over"));
    let mut layers = [text(), plate(true), plate(false)];
    inherit_composition_transfer(&mut layers[..1]);
    inherit_composition_transfer(&mut layers);
    assert!(!layers[0].params.contains_key("fc_encoded_over"));
}

#[test]
fn animation_samples_both_trim_edges_and_rejects_clock_collisions() {
    let duration = Tick(TICKS_PER_SECOND);
    let mut p = Param::new(V::Float(0.));
    let keys = [(-50, 0.), (50, 100.), (150, 50.)];
    animate(&mut p, (1, 100), duration, keys.into_iter().map(|(t, x)| (t, V::Float(x)))).unwrap();
    assert_eq!(p.keyframes.len(), 3);
    assert_eq!(p.keyframes[0].time, Tick::ZERO);
    assert_eq!(p.keyframes[2].time, duration);
    assert_eq!(p.value_at(Tick::ZERO), V::Float(50.));
    assert_eq!(p.value_at(Tick(TICKS_PER_SECOND / 4)), V::Float(75.));
    assert_eq!(p.value_at(duration), V::Float(75.));
    for timescale in [0, 100] {
        let mut p = Param::new(V::Float(0.));
        assert!(animate(&mut p, (1, timescale), duration, [(0, V::Float(10.)), (0, V::Float(20.))].into_iter()).is_none());
    }
}

#[test]
fn native_text_and_rectangle_fit_concurrent_motion_after_trimming() {
    for (file, kind) in [("03-font-test.mogrt", graphic::TEXT_LAYER), ("04-no-controls.mogrt", graphic::SHAPE_LAYER)] {
        let Some(bytes) = local_template(file) else { return };
        let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
        let mut comp = craft_mogrt::composition::decode(&report).unwrap();
        comp.timescale = 100;
        let l = &mut comp.layers[0];
        l.keys = vec![(0, 50.), (200, 150.)];
        l.positions = vec![(0, [100., 200.]), (200, [500., 600.])];
        let duration = Tick(TICKS_PER_SECOND * 3 / 2);
        let graphic = resolve(&report.template, comp, "native", duration, [1920, 1080]).unwrap();
        let (layers, _) = graphic.template.instantiate((960, 540));
        let layer = layers.iter().find(|e| e.effect == kind).unwrap();
        for key in ["scale", "position"] {
            assert_eq!(layer.params[key].keyframes.last().unwrap().time, duration);
        }
        for (t, x, y, scale) in [(Tick::ZERO, 50., 100., 0.25), (Tick(TICKS_PER_SECOND), 150., 200., 0.5), (duration, 200., 250., 0.625)] {
            let tr = graphic::eval_layer(layer, t, (960, 540)).unwrap().transform;
            assert_eq!(tr.position, Vec2::new(x, y));
            assert_eq!(tr.scale, Vec2::new(scale, scale));
        }
    }
}

#[test]
fn recovery_preserves_optional_empty_text_and_reserves_published_ids() {
    let Some(bytes) = local_template("02-native-graphic.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let mut main = source.items.iter().find(|i| !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Text(_), .. })).unwrap().clone();
    main.id = "main".into();
    let mut optional = main.clone();
    optional.id = "main_size".into();
    optional.role = Role::Editable { default: DefaultValue::Text(String::new()), font: None };
    source.items = vec![main, optional];
    let recover = |src: &Template| titles(src, "legacy", Tick(TICKS_PER_SECOND), [1920, 1080]);
    let (graphic, _) = recover(&source).unwrap();
    let template = graphic.template;
    assert_eq!(template.layers.len(), 2);
    assert_eq!(template.controls.len(), 10);
    let c = template.controls.iter().find(|v| v.id == "main_size").unwrap();
    assert_eq!(c.kind, ControlKind::Text);
    assert_eq!(c.layer, layer_uid(&template.layers[1]));
    assert_eq!(template.layers[1].params["text"].value, V::Text(String::new()));
    source.items[0].hidden = true;
    assert!(recover(&source).is_none());
}

#[test]
fn partial_text_retains_shadow_motion_and_separate_unmatched_fields() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let mut report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    let mut comp = craft_mogrt::composition::decode(&report).unwrap();
    let mut extra =
        report.template.items.iter().find(|item| !item.hidden && matches!(item.role, Role::Editable { default: DefaultValue::Text(_), .. })).unwrap().clone();
    let id = extra.id.clone();
    extra.id = "other".into();
    report.template.items.push(extra);
    let target = comp.controls[&id];
    let layer = comp.layers.iter_mut().find(|l| l.id == target.layer && l.composition == target.composition).unwrap();
    comp.timescale = 100;
    layer.positions = vec![(0, [120., 240.]), (100, [320., 440.])];
    let (result, count) = partial_text(&report.template, comp, Default::default(), "legacy", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    assert_eq!(count, 1);
    let template = result.template;
    let binding = |key: &str| template.controls.iter().find(|c| c.id == key).unwrap().layer;
    let uid = binding(&id);
    assert_ne!(uid, binding("other"));
    let native = template.layers.iter().find(|l| layer_uid(l) == uid).unwrap();
    assert_eq!(native.params["shadow"].value, V::Bool(true));
    assert_eq!(native.params["position"].value_at(Tick(TICKS_PER_SECOND / 2)), V::Vec2(Vec2::new(220., 340.)));
    assert!(!template.controls.iter().any(|c| c.layer == uid && c.param == "position"));
    assert!(template.controls.iter().any(|c| c.layer == uid && c.param == "fc_native_offset"));
    let mut shifted = native.clone();
    set(&mut shifted, "fc_native_offset", V::Vec2(Vec2::new(30., -20.)));
    let at = graphic::eval_layer(&shifted, Tick(TICKS_PER_SECOND / 2), (1920, 1080)).unwrap();
    assert_eq!(at.transform.position, Vec2::new(250., 320.));
    assert!(shifted.params["position"].is_animated());
    assert!(template.controls.iter().any(|c| c.layer == binding("other") && c.param == "position"));
}

#[test]
fn styles_only_restore_type_without_importing_unplaced_text_or_motion() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    let comp = craft_mogrt::composition::decode(&report).unwrap();
    let item = report.template.items.iter().find(|item| !item.hidden && matches!(item.role, Role::Editable { default: DefaultValue::Text(_), .. })).unwrap();
    let target = comp.controls[&item.id];
    let mut style = comp.layers.into_iter().find(|l| l.id == target.layer && l.composition == target.composition).unwrap().content;
    let Content::Text { face, fill, size, value, .. } = &mut style else { panic!() };
    *face = "Example".into();
    *fill = [0.1, 0.2, 0.3, 1.];
    *size = 86.;
    *value = "Unpublished text".into();
    let apply = |styles| styled_text(&report.template, styles, "legacy", Tick(TICKS_PER_SECOND), [1920, 1080]);
    assert!(apply(Default::default()).is_none());
    let (result, count) = apply(std::collections::HashMap::from([(item.id.clone(), style)])).unwrap();
    assert_eq!(count, 1);
    let layer = &result.template.layers[0];
    assert_eq!(layer.params["font"].value, V::Text("Example".into()));
    assert_eq!(layer.params["fill_color"].value, V::Color([0.1, 0.2, 0.3, 1.]));
    assert_eq!(layer.params["size"].value, V::Float(86.));
    assert_ne!(layer.params["text"].value, V::Text("Unpublished text".into()));
    assert!(!layer.params["position"].is_animated());
    assert_eq!(layer.params["shadow"].value, V::Bool(false));
}

#[test]
fn recovered_group_point_requires_unambiguous_confirmation_and_preserves_the_original_canvas() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let mut subtitle = source.items.iter().find(|i| !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Text(_), .. })).unwrap().clone();
    subtitle.id = "subtitle".into();
    source.items.push(subtitle.clone());
    let mut point = subtitle;
    point.id = "translation".into();
    point.label = "Translate text".into();
    point.role = Role::Editable { default: DefaultValue::Pair([610., 520.]), font: None };
    source.items.push(point.clone());
    let (mut graphic, _) = titles(&source, "legacy", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    let count = graphic.template.controls.len();
    let (before, _) = graphic.template.instantiate((1280, 720));
    assert!(bind_text_position(&source, "other", &mut graphic).is_none());
    point.id = "second".into();
    point.label = "Secondary point".into();
    source.items.push(point);
    assert!(bind_text_position(&source, "translation", &mut graphic).is_none());
    source.items.pop();
    assert_eq!(graphic.template.controls.len(), count);
    assert!(bind_text_position(&source, "translation", &mut graphic).is_some());
    assert!(bind_text_position(&source, "translation", &mut graphic).is_none());
    graphic.template.validate().unwrap();
    let (layers, meta) = graphic.template.instantiate((1280, 720));
    let link = meta.template.unwrap();
    assert_eq!(link.controls.len(), count + 1);
    let control = link.controls.iter().find(|c| c.id == "translation").unwrap();
    assert_eq!(control.kind, ControlKind::Position);
    assert_eq!(control.layer, layer_uid(&layers[0]));
    let params = &layers[0].params;
    assert_eq!(params[&control.param].value, V::Vec2(Vec2::new(610., 520.)));
    assert_eq!(params["fc_text_group_origin"].value, params[&control.param].value);
    assert_eq!(params["fc_text_group_canvas"].value, V::Vec2(Vec2::new(1920., 1080.)));
    assert_eq!(layers.len(), 2);
    for (old, new) in before.iter().zip(&layers) {
        assert_eq!(old.params["position"].value, new.params["position"].value);
    }
}

#[test]
fn paired_group_transform_preserves_identity_and_distinguishes_relative_from_absolute() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    source.items.retain(|i| !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Text(_), .. }));
    let mut point = source.items[0].clone();
    point.id = "point".into();
    point.label = "Title Position".into();
    point.role = Role::Unknown;
    let mut scale = point.clone();
    scale.id = "zoom".into();
    scale.label = "Title Scale".into();
    scale.role = Role::Editable { default: DefaultValue::Slider { value: 85., min: Some(0.), max: Some(200.) }, font: None };
    source.items.extend([point.clone(), scale]);
    let create = |s: &Template| titles(s, "paired", Tick(TICKS_PER_SECOND), [800, 600]).unwrap().0;
    for (target, expected, relative) in [(None, [0., 0.], true), (Some(("point", [360., 265.])), [360., 265.], false)] {
        let mut recovered = create(&source);
        assert_eq!(bind_title_position(&source, &mut recovered, target), Some(relative));
        assert!(!estimated_controls(&source, &mut recovered.template).is_empty());
        let t = &recovered.template;
        t.validate().unwrap();
        let control = t.controls.iter().find(|c| c.id == "point").unwrap();
        assert_eq!(control.name.contains("relative offset"), relative);
        let params = &t.layers[0].params;
        assert_eq!(params["fc_text_group_origin"].value, V::Vec2(Vec2::new(expected[0], expected[1])));
        assert_eq!(params[&control.param].value, params["fc_text_group_origin"].value);
        assert_eq!(params["fc_title_zoom"].value, V::Float(85.));
        assert!(t.controls.iter().any(|c| c.id == "zoom" && c.param == "fc_title_zoom"));
        assert_eq!(bind_title_position(&source, &mut recovered, target), None);
    }
    for target in [("other", [360., 265.]), ("point", [f64::NAN, 1.])] {
        assert_eq!(bind_title_position(&source, &mut create(&source), Some(target)), None);
    }
    point.id = "other".into();
    point.label = " title position ".into();
    source.items.push(point);
    assert_eq!(bind_title_position(&source, &mut create(&source), None), None);
}

#[test]
fn fractional_frame_clock_preserves_key_landing_and_clip_end() {
    let mut p = Param::new(V::Float(0.));
    let frame = Tick(TICKS_PER_SECOND / 30000 * 1001);
    let duration = Tick(240 * frame.0);
    let keys = [(0, V::Float(0.)), (1024, V::Float(10.)), (240 * 1024, V::Float(100.))];
    animate(&mut p, (1001, 30720000), duration, keys.into_iter()).unwrap();
    assert_eq!(p.keyframes[1].time, frame);
    assert_eq!(p.keyframes[2].time, duration);
    assert_eq!(p.value_at(duration), V::Float(100.));
    assert!(animate(&mut p, (0, 1), duration, [(0, V::Float(0.))].into_iter()).is_none());
}

#[test]
fn partial_text_keeps_only_real_shadow_bindings_on_the_recovered_layer() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    let decode = || craft_mogrt::composition::decode(&report).unwrap();
    let apply = |comp| partial_text(&report.template, comp, Default::default(), "partial", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap().0.template;
    let comp = decode();
    let property = |channel| comp.controls.iter().find(|(_, t)| t.channel == channel).unwrap().0.clone();
    let text = property(Channel::Text);
    let color = property(Channel::Color);
    let opacity = property(Channel::Opacity);
    let only = property(Channel::Only);
    let template = apply(decode());
    let uid = template.controls.iter().find(|c| c.id == text).unwrap().layer;
    for (id, param) in [(&color, "shadow_color"), (&opacity, "shadow_opacity"), (&only, "shadow_only")] {
        let control = template.controls.iter().find(|c| c.id == *id).unwrap();
        assert_eq!(control.layer, uid);
        assert_eq!(control.param, param);
    }

    let mut foreign = decode();
    foreign.controls.get_mut(&color).unwrap().composition ^= 1;
    let template = apply(foreign);
    assert!(!template.controls.iter().any(|c| c.id == color));
    assert!(template.controls.iter().any(|c| c.id == opacity));

    let mut missing = decode();
    for layer in &mut missing.layers {
        if let Content::Text { shadow, .. } = &mut layer.content {
            *shadow = None;
        }
    }
    let template = apply(missing);
    assert!(template.controls.iter().any(|c| c.id == text));
    assert!(!template.controls.iter().any(|c| c.param.starts_with("shadow_")));
}

#[test]
fn partial_slider_cannot_overwrite_authored_motion() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    for (channel, param) in [(Channel::Rotation, "rotation"), (Channel::LayerOpacity, "opacity")] {
        for animated in [false, true] {
            let mut comp = craft_mogrt::composition::decode(&report).unwrap();
            let (id, target) = comp.controls.iter_mut().find(|(_, t)| t.channel == Channel::Opacity).unwrap();
            let id = id.clone();
            target.channel = channel;
            let layer = comp.layers.iter_mut().find(|l| l.id == target.layer && l.composition == target.composition).unwrap();
            if animated {
                let keys = if channel == Channel::Rotation { &mut layer.rotations } else { &mut layer.opacities };
                *keys = vec![(0, 25.), (100, 75.)];
            }
            comp.timescale = 100;
            let (result, _) = partial_text(&report.template, comp, Default::default(), "partial", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
            let template = result.template;
            assert_eq!(template.controls.iter().any(|c| c.id == id && c.param == param), !animated);
            if animated {
                let curve = &template.layers[0].params[param];
                assert_eq!(curve.value_at(Tick::ZERO), V::Float(25.));
                assert_eq!(curve.value_at(Tick(TICKS_PER_SECOND)), V::Float(75.));
            }
        }
    }
}

#[test]
fn animated_mask_tracks_use_clip_clock_and_keep_trim_boundary() {
    use craft_mogrt::composition::masks::Mask;
    let mut layer = graphic::new_text_layer("sample", Vec2::new(0., 0.), 16.);
    let shape = vec![[0.; 6], [8., 0., 0., 0., 0., 0.], [0., 8., 0., 0., 0., 0.]];
    let mask = Mask {
        edges: vec![(0, [0.5, 0., 2.]), (200, [0.75, 4., -3.])],
        mode: "add",
        inverted: true,
        opacity: 0.75,
        feather: 4.,
        expansion: -3.,
        keys: vec![(0, shape.clone()), (200, shape.clone()), (300, shape)],
    };
    let duration = Tick(TICKS_PER_SECOND);
    assert!(!layer.is_animated());
    attach_masks(&mut layer, vec![mask], (1, 100), duration).unwrap();
    assert!(layer.is_animated());
    let V::Text(json) = &layer.params["fc_native_mask"].value else { panic!() };
    let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(parsed[0]["keys"].as_array().unwrap().len(), 2);
    assert_eq!(parsed[0]["keys"][1]["tick"], 2 * duration.0);
    assert_eq!(parsed[0]["keys"][0]["opacity"], 0.5);
    assert_eq!(parsed[0]["keys"][0]["expansion"], 2.);
    assert_eq!(parsed[0]["keys"][1]["opacity"], 0.75);
    assert_eq!(parsed[0]["inverted"], true);
    assert_eq!(parsed[0]["keys"][1]["feather"], 4.);
    assert_eq!(parsed[0]["keys"][1]["expansion"], -3.);
}

#[test]
fn repeated_text_edits_share_content_and_preserve_instance_transforms() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    let mut comp = craft_mogrt::composition::decode(&report).unwrap();
    let other = craft_mogrt::composition::decode(&report).unwrap();
    let mut layer = other.layers.into_iter().find(|l| matches!(l.content, Content::Text { .. })).unwrap();
    layer.position = [321., 876.];
    layer.positions.clear();
    comp.layers.push(layer);
    let (graphic, count) = partial_text(&report.template, comp, Default::default(), "repeat", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    assert_eq!(count, 2);
    let layers = &graphic.template.layers;
    assert_ne!(layer_uid(&layers[0]), layer_uid(&layers[1]));
    assert_ne!(layers[0].params["position"].value, layers[1].params["position"].value);
    let instances = crate::graphic_templates::text_instances;
    assert_eq!(instances(layers, 0, "text"), vec![0, 1]);
    assert_eq!(instances(layers, 1, "font"), vec![1, 0]);
    assert_eq!(instances(layers, 0, "position"), vec![0]);
    assert_eq!(instances(layers, 0, "fc_native_offset"), vec![0, 1]);
}

#[test]
fn generated_case_control_preserves_text_and_avoids_published_ids() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let item = source.items.iter().find(|i| !i.hidden && matches!(i.role, Role::Editable { default: DefaultValue::Text(_), .. })).unwrap().clone();
    let id = item.id.clone();
    let mut reserved = item;
    reserved.id = format!("{id}_caps");
    reserved.hidden = true;
    source.items.push(reserved);
    let (mut graphic, _) = titles(&source, "test", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    set(&mut graphic.template.layers[0], "fc_text_instance", V::Text("repeat".into()));
    graphic.template.layers.push(graphic.template.layers[0].clone());
    ensure_uids(&mut graphic.template.layers);
    let before = graphic.template.layers[0].params["text"].clone();
    assert!(case_controls(&source, &mut graphic, &[(id.clone(), "controller_uppercase")].into()));
    let toggle = graphic.template.controls.iter().find(|c| c.param == "caps").unwrap();
    assert_eq!(toggle.kind, ControlKind::Checkbox);
    assert_ne!(toggle.id, format!("{id}_caps"));
    assert_eq!(graphic.template.layers[0].params["caps"].value, V::Choice(1));
    assert_eq!(graphic.template.layers[1].params["caps"].value, V::Choice(1));
    assert_eq!(graphic.template.layers[0].params["text"].value, before.value);
}

#[test]
fn native_visibility_is_half_open_and_survives_opacity_edits() {
    let mut layer = graphic::new_text_layer("Gate", Vec2::new(50., 20.), 18.);
    let d = Tick(TICKS_PER_SECOND);
    visibility(&mut layer, 1, 3, (1, 4), d).unwrap();
    set(&mut layer, "opacity", V::Float(42.));
    let sample = |n| graphic::eval_layer(&layer, Tick(n), (1920, 1080)).unwrap().transform.opacity;
    for (tick, want) in [(0, 0.), (d.0 / 4 - 1, 0.), (d.0 / 4, 0.42), (3 * d.0 / 4 - 1, 0.42), (3 * d.0 / 4, 0.)] {
        assert!((sample(tick) - want).abs() < 1e-6);
    }
}

#[test]
fn partial_graphics_preserve_animated_backplates_without_rebinding_text() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let Some(rect) = local_template("04-no-controls.mogrt") else { return };
    let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    let shape = craft_mogrt::read(rect.into(), &Default::default()).unwrap();
    let mut comp = craft_mogrt::composition::decode(&report).unwrap();
    comp.layers.retain(|l| matches!(l.content, Content::Text { .. }));
    let mut plate = craft_mogrt::composition::decode(&shape).unwrap().layers.remove(0);
    plate.composition = u32::MAX;
    plate.positions = vec![(0, [0., 0.]), (100, [10., 100.])];
    comp.layers.push(plate);
    let (g, count) = partial_text(&report.template, comp, Default::default(), "plate", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    assert_eq!(count, 1);
    let layers = &g.template.layers;
    assert_eq!(layers[0].effect, graphic::SHAPE_LAYER);
    assert!(layers[0].params["position"].is_animated());
    assert_eq!(layers[1].effect, graphic::TEXT_LAYER);
    assert!(g.template.controls.iter().all(|c| c.layer == layer_uid(&layers[1])));
}

#[test]
fn published_shadow_sliders_require_an_actual_shadow() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    for (channel, param) in [(Channel::ShadowDistance, "shadow_distance"), (Channel::ShadowSoftness, "shadow_blur")] {
        let mut comp = craft_mogrt::composition::decode(&report).unwrap();
        let (id, t) = comp.controls.iter_mut().find(|(_, t)| t.channel == Channel::Opacity).unwrap();
        t.channel = channel;
        let item = report.template.items.iter().find(|i| i.id == *id).unwrap();
        let mut empty = graphic::new_text_layer("", Default::default(), 24.);
        assert!(bind(&mut empty, item, channel).is_none());
        let result = partial_text(&report.template, comp, Default::default(), "fx", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
        assert!(result.0.template.controls.iter().any(|c| c.id == item.id && c.param == param));
    }
}

#[test]
fn instance_sizes_keep_relative_style_and_restore_exactly() {
    use crate::graphic_templates::relative_size;
    let mut a = graphic::new_text_layer("a", Default::default(), 40.);
    let mut b = graphic::new_text_layer("a", Default::default(), 60.);
    assert_eq!(relative_size(&a, &b, 40.), None);
    set(&mut a, "fc_instance_size", V::Float(40.));
    set(&mut b, "fc_instance_size", V::Float(60.));
    assert_eq!(relative_size(&a, &b, 20.), Some(30.));
    set(&mut b, "size", V::Float(30.));
    assert_eq!(relative_size(&a, &b, 40.), Some(60.));
}

#[test]
fn projected_shadow_curves_survive_trim_and_a_published_opacity_slider() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let report = craft_mogrt::read(bytes.into(), &Default::default()).unwrap();
    let mut comp = craft_mogrt::composition::decode(&report).unwrap();
    comp.timescale = 100;
    let layer = comp.layers.iter_mut().find(|l| matches!(&l.content, Content::Text { shadow: Some(_), .. })).unwrap();
    let Content::Text { shadow: Some(s), .. } = &mut layer.content else { panic!() };
    for (i, keys) in s.motion.iter_mut().enumerate() {
        let x = i as f64;
        *keys = vec![(0, x), (200, x + 80.)];
    }
    let tpl = partial_text(&report.template, comp, Default::default(), "shadow", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap().0.template;
    let l = tpl.layers.iter().find(|l| l.effect == graphic::TEXT_LAYER).unwrap();
    for (i, name) in ["shadow_opacity", "shadow_angle", "shadow_distance", "shadow_blur"].iter().enumerate() {
        assert_eq!(l.params[*name].value_at(Tick(TICKS_PER_SECOND)), V::Float(i as f64 + 40.));
        assert!(!tpl.controls.iter().any(|c| c.param == *name));
    }
}

#[test]
fn shared_color_links_do_not_override_unrelated_text_instances() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let item = source.items.iter().find(|i| matches!(i.role, Role::Editable { default: DefaultValue::Rgba(_), .. })).unwrap();
    let mut t = titles(&source, "test", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap().0.template;
    t.layers = vec![t.layers[0].clone(); 3];
    ensure_uids(&mut t.layers);
    for (i, l) in t.layers.iter_mut().enumerate() {
        set(l, "fc_text_instance", V::Text(if i == 2 { "b" } else { "a" }.into()));
        if i != 1 {
            set(l, "fc_fill_link", V::Text(item.id.clone()));
        }
    }
    set(&mut t.layers[1], "fc_glow_a_link", V::Text(item.id.clone()));
    set(&mut t.layers[1], "fc_glow_a", V::Color([1.; 4]));
    bind_fills(&source, &mut t);
    assert_eq!(crate::graphic_templates::control_targets(&t.layers, 0, "fill_color"), vec![(0, "fill_color"), (1, "fc_glow_a"), (2, "fill_color")]);
    assert_eq!(t.controls.iter().filter(|c| c.id == item.id && c.param == "fill_color").count(), 1);
    let targets = crate::graphic_templates::text_instances;
    assert_eq!(targets(&t.layers, 0, "fill_color"), vec![0, 2]);
    assert_eq!(targets(&t.layers, 1, "fill_color"), vec![1]);
    assert_eq!(targets(&t.layers, 0, "text"), vec![0, 1]);
    t.validate().unwrap();
}

#[test]
fn preview_switch_is_shared_but_gradient_edits_are_local() {
    let mut layers = vec![graphic::new_shape_layer(0, Vec2::new(30., 30.), Vec2::new(50., 50.), vec![]); 3];
    ensure_uids(&mut layers);
    for layer in &mut layers[..2] {
        set(layer, "fc_path_stops", V::Text("[[0,[1,0,0,1]],[1,[0,0,1,1]]]".into()));
        set(layer, "fc_path_preview", V::Bool(true));
        set(layer, "fc_path_opacity", V::Float(80.));
    }
    let mut t = GraphicsTemplate {
        id: "test".into(),
        name: "Vector test".into(),
        duration: Tick(TICKS_PER_SECOND),
        canvas: [1920, 1080],
        layers,
        ..Default::default()
    };
    let mut warnings = vec![];
    path_controls(&mut t, &mut warnings);
    t.validate().unwrap();
    assert_eq!(t.controls.len(), 7);
    assert_eq!(warnings.len(), 1);
    let targets = crate::graphic_templates::control_targets;
    assert_eq!(targets(&t.layers, 0, "fc_path_preview"), vec![(0, "fc_path_preview"), (1, "fc_path_preview")]);
    for name in ["gradient_start", "gradient_end", "fc_path_opacity"] {
        assert_eq!(targets(&t.layers, 1, name), vec![(1, name)]);
    }
}

#[test]
fn editable_alpha_uses_the_swatch_channel_with_a_separate_position() {
    let mut layer = graphic::new_shape_layer(0, Vec2::new(30., 30.), Vec2::new(50., 50.), vec![]);
    set(&mut layer, "fc_path_stops", V::Text("[[0,[1,0,0,1]],[1,[0,1,0,0]]]".into()));
    set(&mut layer, "fc_path_opacity", V::Float(100.));
    for (i, v) in [0., 100.].into_iter().enumerate() {
        set(&mut layer, &format!("fc_path_alpha_pos_{i}"), V::Float(v));
    }
    let mut t = GraphicsTemplate {
        id: "test".into(),
        name: "Gradient".into(),
        duration: Tick(TICKS_PER_SECOND),
        canvas: [1920, 1080],
        layers: vec![layer],
        ..Default::default()
    };
    ensure_uids(&mut t.layers);
    path_controls(&mut t, &mut vec![]);
    t.validate().unwrap();
    let sliders = t.controls.iter().filter(|c| c.is_stop_alpha()).map(|c| c.param.as_str()).collect::<Vec<_>>();
    assert_eq!(sliders, ["gradient_start", "gradient_end"]);
    let alpha = t.controls.iter().find(|c| c.is_stop_alpha()).unwrap();
    assert_eq!(alpha.slider_value(&V::Color([0., 0., 0., 0.75])), Some(75.));
    assert!(t.controls.iter().any(|c| c.param == "fc_path_alpha_pos_1" && c.max == Some(100.)));
}

#[test]
fn preview_keeps_instance_path_when_painted_behind_nested_text() {
    let shape = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(10., 10.), vec![]);
    let mut layers = vec![shape.clone(), graphic::new_text_layer("Name", Vec2::new(0., 0.), 20.), shape.clone(), shape];
    ensure_uids(&mut layers);
    let ids = layers.iter().map(layer_uid).collect::<Vec<_>>();
    for (l, path) in layers.iter_mut().zip(["1/2", "1/3", "4/5", "4/6"]) {
        set(l, "fc_nested_path", V::Text(path.into()));
    }
    set(&mut layers[3], "fc_base_preview", V::Bool(true));
    keep_preview_behind_text(&mut layers);
    assert_eq!(layers.iter().map(layer_uid).collect::<Vec<_>>(), [ids[0], ids[3], ids[1], ids[2]]);
    assert_eq!(layers[1].params["fc_nested_path"].value, V::Text("4/6".into()));
}

#[test]
fn incomplete_artwork_cannot_cover_editable_text() {
    let shape = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(50., 50.), vec![]);
    let text = graphic::new_text_layer("Example", Vec2::new(0., 0.), 20.);
    let mut layers = vec![shape.clone(), text.clone(), shape.clone(), text, shape.clone(), shape];
    ensure_uids(&mut layers);
    let ids = layers.iter().map(layer_uid).collect::<Vec<_>>();
    for i in [2, 5] {
        set(&mut layers[i], "fc_base_preview", V::Bool(true));
    }
    keep_preview_behind_text(&mut layers);
    assert_eq!(layers.iter().map(layer_uid).collect::<Vec<_>>(), [0, 2, 5, 1, 3, 4].map(|i| ids[i]));
}

#[test]
fn estimated_shading_requires_matching_pairs_and_unpainted_contours() {
    let mut shape = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(30., 60.), vec![]);
    set(&mut shape, "fc_vector_outline", V::Bool(true));
    set(&mut shape, "stroke", V::Bool(true));
    set(&mut shape, "fill_color", V::Color([1., 0.4, 0., 1.]));
    let mut text = graphic::new_text_layer("Sample", Vec2::new(0., 0.), 24.);
    set(&mut text, "fill_color", V::Color([1., 0.6, 0., 1.]));
    set(&mut text, "fc_gradient_style", V::Text("demo".into()));
    set(&mut text, "fc_gradient_amount", V::Float(100.));
    let mut layers = vec![shape.clone(), shape.clone(), text.clone(), text];
    assert_eq!(accent_style(&shape, &layers), Some((V::Text("demo".into()), 75.)));
    set(&mut layers[3], "fc_gradient_style", V::Text("different".into()));
    assert!(accent_style(&shape, &layers).is_none());
    layers[3] = layers[2].clone();
    set(&mut shape, "fc_path_stops", V::Text("[]".into()));
    assert!(accent_style(&shape, &layers).is_none());
}

#[test]
fn tritone_edits_preserve_alpha_and_unlinked_paint() {
    let mut shape = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(30., 60.), vec![]);
    set(&mut shape, "fill_color", V::Color([0.5, 0., 0., 0.25]));
    link_plate_colors(&mut shape, Some(("mid".into(), [1., 0., 0., 1.], [0.5, 0.])), None);
    set(&mut shape, "fc_mid_color", V::Color([0., 1., 0., 1.]));
    let spec = graphic::eval_layer(&shape, Tick::ZERO, (100, 100)).unwrap();
    assert_eq!(spec.appearance.fill, Some([0., 0.5, 0., 0.25]));
}
#[test]
fn ramp_colors_follow_proven_links_only() {
    let mut shape = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(30., 60.), vec![]);
    set(&mut shape, "gradient_start", V::Color([1., 0., 0., 1.]));
    set(&mut shape, "gradient_end", V::Color([1., 0., 0., 1.]));
    let mut layers = vec![shape.clone(), shape];
    link_ramp(&mut layers[0], [Some("a".into()), None]);
    link_ramp(&mut layers[1], [None, Some("a".into())]);
    assert_eq!(super::super::super::control_targets(&layers, 0, "gradient_start"), [(0, "gradient_start"), (1, "gradient_end")]);
    assert_eq!(super::super::super::control_targets(&layers, 0, "gradient_end"), [(0, "gradient_end")]);
}

#[test]
fn estimated_switch_requires_case_projection_and_keeps_source_text() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let i = source.items.iter().position(|v| !v.hidden && matches!(v.role, Role::Editable { default: DefaultValue::Text(_), .. })).unwrap();
    let mut switch = source.items[i].clone();
    let id = switch.id.clone();
    switch.label = "Force Uppercase".into();
    switch.id = "published.switch".into();
    switch.source_index = 999;
    switch.role = Role::Editable { default: DefaultValue::Checkbox(true), font: None };
    source.items.insert(i + 1, switch);
    let (mut g, _) = titles(&source, "test", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    assert!(estimated_controls(&source, &mut g.template).is_empty());
    let text = g.template.layers[0].params["text"].clone();
    assert!(case_controls(&source, &mut g, &[(id, "controller_uppercase_expression")].into()));
    let count = g.template.controls.len();
    assert_eq!(estimated_controls(&source, &mut g.template), vec![999]);
    assert_eq!(g.template.controls.len(), count);
    assert_eq!(g.template.layers[0].params["text"].value, text.value);
    assert_eq!(g.template.layers[0].params["caps"].value, V::Choice(1));
    assert!(g.template.controls.iter().any(|c| c.id == "published.switch" && c.param == "caps"));
}

#[test]
fn alternate_plate_rejects_ambiguous_siblings() {
    let Some(bytes) = local_template("01-lower-third.mogrt") else { return };
    let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
    let (mut g, _) = titles(&source, "test", Tick(TICKS_PER_SECOND), [1920, 1080]).unwrap();
    let mut item = source.items.iter().find(|i| !i.hidden).unwrap().clone();
    source.items.clear();
    for (name, default) in
        [("alt", DefaultValue::Checkbox(true)), ("mid", DefaultValue::Rgba([0., 0., 1., 1.])), ("edge", DefaultValue::Rgba([1., 0., 0., 1.]))]
    {
        item.id = name.into();
        item.role = Role::Editable { default, font: None };
        source.items.push(item.clone());
    }
    let mut plate = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(10., 10.), Vec::new());
    for k in ["stroke", "fc_vector_outline"] {
        set(&mut plate, k, V::Bool(true));
    }
    for k in ["stroke_color", "fill_color"] {
        set(&mut plate, k, V::Color([1.; 4]));
    }
    set(&mut plate, "fc_requires_alt", V::Bool(false));
    g.template.layers = vec![plate.clone(); 2];
    set(&mut plate, "fc_mid_link", V::Text("mid".into()));
    set(&mut plate, "fc_stroke_link", V::Text("edge".into()));
    for on in [true, true, false, false] {
        set(&mut plate, "fc_requires_alt", V::Bool(on));
        g.template.layers.push(plate.clone());
    }
    assert!(!alternate_plate(&mut g.template, &source));
    g.template.layers.remove(0);
    let mut named = g.template.clone();
    for l in &mut named.layers {
        l.params.remove("fc_stroke_link");
    }
    let mut controls = source.clone();
    controls.items[1].label = "Highlight Emblem Color".into();
    controls.items[2].label = "Main Emblem Color".into();
    assert!(alternate_plate(&mut named, &controls));
    assert_eq!(named.layers[0].params["fill_color"].value, V::Color([1., 0., 0., 1.]));
    assert_eq!(named.layers[0].params["stroke_color"].value, V::Color([0., 0., 1., 1.]));
    assert!(alternate_plate(&mut g.template, &source));
    assert_eq!(g.template.layers[0].params["fill_color"].value, V::Color([0., 0., 1., 1.]));
    assert!(!alternate_plate(&mut g.template, &source));
}
