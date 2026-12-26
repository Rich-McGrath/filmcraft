use super::{EffectInstance, LayerContent, LayerSpec, ParamValue, Tick, Vec2};
use filmcraft_project::graphic::{LinearGradient, VectorGradient, is_layer};

pub(super) fn place(effects: &[EffectInstance], t: Tick, specs: &mut [LayerSpec]) {
    let Some(toggle) = effects.iter().find_map(|e| e.params.get("fc_corner_preview")) else { return };
    let enabled = matches!(toggle.value_at(t), ParamValue::Bool(true));
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut height = 0_f64;
    let mut opacity = 0_f32;
    let mut fringe = [None; 2];
    let mut shifting = false;
    if enabled {
        for (e, s) in effects.iter().filter(|e| is_layer(e)).zip(specs.iter()) {
            if !s.enabled || s.transform.opacity <= 0. || !matches!(s.content, LayerContent::Text(_)) || !e.params.contains_key("fc_text_instance") {
                continue;
            }
            let Some([l, top, r, b]) = super::super::text_ink_bounds(s) else { continue };
            bounds = [bounds[0].min(l), bounds[1].min(top), bounds[2].max(r), bounds[3].max(b)];
            height = height.max(b - top);
            opacity = opacity.max(s.transform.opacity);
            if let Some(ParamValue::Vec2(v)) = e.params.get("fc_pass_shift").map(|p| &p.value)
                && v.x.abs() > 0.
                && let Some(color) = s.appearance.fill
            {
                fringe[usize::from(v.x > 0.)] = Some(color);
                shifting |= e.params.contains_key("fc_char_0_0") && !super::settled(e, t, s);
            }
        }
    }
    for (e, s) in effects.iter().filter(|e| is_layer(e)).zip(specs) {
        let Some(ParamValue::Choice(index @ 0..=1)) = e.params.get("fc_corner_index").map(|p| &p.value) else { continue };
        let LayerContent::Shape(shape) = &mut s.content else { continue };
        if !enabled || !(1.0..=16384.).contains(&height) {
            s.enabled = false;
            continue;
        }
        // Keep the decoration proportional to the block on wide titles,
        // with a minimum and maximum relative to the row height.
        let side = ((bounds[2] - bounds[0]) / 24.).clamp(height * 0.32, height * 0.45);
        shape.size = (side as f32, side as f32);
        s.transform.scale = Vec2::new(1., 1.);
        s.transform.opacity *= opacity;
        s.transform.position = center(bounds, side, *index);
        if let [Some(left), Some(right)] = fringe
            && let Some(fill) = s.appearance.fill
        {
            let edge = if shifting { 0.12 } else { 0.07 };
            let width = side as f32 / (1. - 2. * edge);
            shape.size.0 = width;
            s.appearance.gradient = Some(split_ink(width, edge, [left, fill, right]));
        }
    }
}

fn split_ink(width: f32, edge: f32, [left, fill, right]: [[f32; 4]; 3]) -> LinearGradient {
    let stops = vec![(0., left), (edge, left), (edge, fill), (1. - edge, fill), (1. - edge, right), (1., right)];
    let alpha_stops = stops.iter().map(|(t, c)| (*t, c[3])).collect();
    LinearGradient {
        start: left,
        end: right,
        angle: 0.,
        offset: 0.,
        radial: None,
        encoded: true,
        vector: Some(VectorGradient { origin: [-width / 2., 0.], axis: [width, 0.], radial: false, stops, alpha_stops, opacity: 1. }),
    }
}
fn center([l, top, r, b]: [f64; 4], side: f64, index: u32) -> Vec2 {
    if index == 0 { Vec2::new(r + side * 0.5, top - side * 1.2) } else { Vec2::new(l - side * 0.5, b + side * 1.2) }
}

#[test]
fn corner_centers_leave_seven_tenths_of_a_side_clear() {
    let ink = [10., 30., 100., 70.];
    assert_eq!(center(ink, 10., 0), Vec2::new(105., 18.));
    assert_eq!(center(ink, 10., 1), Vec2::new(5., 82.));
}
