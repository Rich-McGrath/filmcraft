use super::*;
use crate::graphic_templates::tests::local_template;

#[test]
fn animation_samples_both_trim_edges_and_rejects_clock_collisions() {
    let duration = Tick(TICKS_PER_SECOND);
    let mut p = Param::new(V::Float(0.));
    let keys = [(-50, 0.), (50, 100.), (150, 50.)];
    animate(&mut p, 100, duration, keys.into_iter().map(|(t, x)| (t, V::Float(x)))).unwrap();
    assert_eq!(p.keyframes.len(), 3);
    assert_eq!(p.keyframes[0].time, Tick::ZERO);
    assert_eq!(p.keyframes[2].time, duration);
    assert_eq!(p.value_at(Tick::ZERO), V::Float(50.));
    assert_eq!(p.value_at(Tick(TICKS_PER_SECOND / 4)), V::Float(75.));
    assert_eq!(p.value_at(duration), V::Float(75.));
    for timescale in [0, 100] {
        let mut p = Param::new(V::Float(0.));
        assert!(animate(&mut p, timescale, duration, [(0, V::Float(10.)), (0, V::Float(20.))].into_iter()).is_none());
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
