//! Approximate group translation for recovered title tracks. Evaluate after
//! layer animation and pins so an edit never rewrites the underlying curves.
use super::{EffectInstance, LayerContent, LayerSpec, Tick, Vec2};
use filmcraft_project::ParamValue;

// On edited two-line titles, apply the same common-width constraint at
// evaluation time. Never rewrite position, size, masks or animation keys.
// Measure using the original point sizes so manual size edits survive.
fn refit(effects: &[EffectInstance], specs: &mut [LayerSpec]) -> Option<()> {
    let mut rows = Vec::new();
    let mut changed = false;
    let mut widths = [0.0_f64; 2];
    let mut inputs = effects.iter().filter(|e| filmcraft_project::graphic::is_layer(e));
    for (i, s) in specs.iter().enumerate() {
        let layer = inputs.next()?;
        if !layer.params.contains_key("fc_fitted_width") {
            continue;
        }
        if rows.len() >= 32 {
            return None;
        }
        let ParamValue::Choice(row @ 0..=1) = layer.params.get("fc_fitted_row")?.value else {
            return None;
        };
        let ParamValue::Text(source) = &layer.params.get("fc_fitted_source")?.value else {
            return None;
        };
        let LayerContent::Text(t) = &s.content else {
            return None;
        };
        changed |= source != &t.text;
        rows.push((i, row as usize, layer));
    }
    if !changed {
        return None;
    }
    for &(i, row, layer) in &rows {
        let mut measure = specs[i].clone();
        let LayerContent::Text(t) = &mut measure.content else {
            return None;
        };
        if let Some(size) = layer.params.get("fc_instance_size").and_then(|p| p.value.as_f64()) {
            t.size = size as f32;
        }
        let [x, _, r, _] = super::text_ink_bounds(&measure)?;
        widths[row] = widths[row].max(r - x);
    }
    let (wide, ratio) = shrink(widths)?;
    for (i, row, _) in rows {
        if row != wide {
            continue;
        }
        let s = &mut specs[i];
        let [x, y, r, b] = super::text_ink_bounds(s)?;
        let center = Vec2::new((x + r) * 0.5, (y + b) * 0.5);
        let tr = &mut s.transform;
        tr.position.x = center.x + (tr.position.x - center.x) * ratio;
        tr.position.y = center.y + (tr.position.y - center.y) * ratio;
        tr.scale.x *= ratio;
        tr.scale.y *= ratio;
    }
    Some(())
}

fn shrink([a, b]: [f64; 2]) -> Option<(usize, f64)> {
    if !a.is_finite() || !b.is_finite() || a <= 0. || b <= 0. {
        return None;
    }
    let ratio = a.min(b) / a.max(b);
    (0.5..0.999).contains(&ratio).then_some((usize::from(b > a), ratio))
}
#[test]
fn width_reflow_limits() {
    assert_eq!(shrink([300., 400.]), Some((1, 0.75)));
    assert_eq!(shrink([400., 300.]), Some((0, 0.75)));
    assert!(shrink([100., 500.]).is_none());
    assert!(shrink([0., 0.]).is_none());
}

// A local width response modifies the animated scale about the authored
// anchor. No expression text or script engine is required during playback.
fn width_factor(curve: &[f64; 17], ratio: f64) -> Option<f64> {
    if !(0.25..=4.).contains(&ratio) || curve[8] != 1. || curve.iter().any(|x| !x.is_finite() || *x <= 0.) {
        return None;
    }
    let x = ratio.log2() * 4. + 8.;
    let i = (x as usize).min(15);
    let f = curve[i] + (curve[i + 1] - curve[i]) * (x - i as f64);
    (0.125..=8.).contains(&f).then_some(f)
}

fn respond(layer: &EffectInstance, spec: &mut LayerSpec) -> Option<()> {
    let ParamValue::Text(source) = &layer.params.get("fc_width_source")?.value else { return None };
    let LayerContent::Text(now) = &spec.content else { return None };
    if source == &now.text || now.text.len() > 1024 || source.len() > 1024 || spec.transform.rotation != 0. {
        return None;
    }
    let ParamValue::Text(data) = &layer.params.get("fc_width_curve")?.value else { return None };
    if data.len() > 512 {
        return None;
    }
    let curve = serde_json::from_str::<[f64; 17]>(data).ok()?;
    let mut stored = spec.clone();
    let LayerContent::Text(orig) = &mut stored.content else { return None };
    orig.text.clone_from(source);
    let width = |s: &LayerSpec| {
        let [x, _, r, _] = super::text_ink_bounds(s)?;
        Some(r - x)
    };
    let f = width_factor(&curve, width(spec)? / width(&stored)?)?;
    spec.transform.scale.x *= f;
    spec.transform.scale.y *= f;
    Some(())
}

#[test]
fn width_factor_interpolates_and_limits_extrapolation() {
    let curve = std::array::from_fn(|i| 2f64.powf((8. - i as f64) / 4.));
    assert_eq!(width_factor(&curve, 2.), Some(0.5));
    assert_eq!(width_factor(&curve, 0.), None);
}

fn row_correction(effects: &[EffectInstance], t: Tick, canvas: (u32, u32)) -> Option<f64> {
    let mut controls = effects.iter().filter(|l| l.params.contains_key("fc_center_rows"));
    let source = controls.next()?;
    if controls.next().is_some() || !matches!(source.params.get("fc_center_rows")?.value_at(t), ParamValue::Bool(true)) {
        return None;
    }
    let ParamValue::Vec2(dimensions) = source.params.get("fc_rows_canvas")?.value else { return None };
    if !(1.0..=16384.).contains(&dimensions.x) || !(1.0..=16384.).contains(&dimensions.y) {
        return None;
    }
    Some((f64::from(canvas.0) / dimensions.x).min(f64::from(canvas.1) / dimensions.y))
}

// Keep an edited row within the original title block. Measure the
// original at the current transform so keyframes, manual position and
// scale edits survive. Recenter around the ink, not the font origin.
fn fit_edited_row(layer: &EffectInstance, spec: &mut LayerSpec) -> Option<()> {
    let ParamValue::Text(source) = &layer.params.get("fc_row_source")?.value else { return None };
    let LayerContent::Text(text) = &spec.content else { return None };
    let room = layer.params.get("fc_row_room")?.value.as_f64()?;
    if text.text == *source || text.text.len() > 1024 || source.len() > 1024 || !(1.0..=128.).contains(&room) || spec.transform.rotation != 0. {
        return None;
    }
    let mut stored = spec.clone();
    let LayerContent::Text(original) = &mut stored.content else { return None };
    original.text.clone_from(source);
    let [l, t, r, b] = super::text_ink_bounds(&stored)?;
    let mut edited = spec.clone();
    let _ = respond(layer, &mut edited);
    let [x, y, right, bottom] = super::text_ink_bounds(&edited)?;
    let ratio = (((r - l) * room) / (right - x)).min(1.);
    if !ratio.is_finite() || ratio <= 0. {
        return None;
    }
    let tr = &mut edited.transform;
    tr.position.x = (l + r) * 0.5 + (tr.position.x - (x + right) * 0.5) * ratio;
    tr.position.y = (t + b) * 0.5 + (tr.position.y - (y + bottom) * 0.5) * ratio;
    tr.scale.x *= ratio;
    tr.scale.y *= ratio;
    spec.transform = edited.transform;
    Some(())
}

pub(super) fn translate(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), specs: &mut [LayerSpec]) {
    let rows = row_correction(effects, t, canvas);
    for (layer, spec) in effects.iter().filter(|e| filmcraft_project::graphic::is_layer(e)).zip(specs.iter_mut()) {
        if rows.is_none() || fit_edited_row(layer, spec).is_none() {
            let _ = respond(layer, spec);
        }
        if let Some(ParamValue::Vec2(v)) = layer.params.get("fc_pass_shift").map(|p| &p.value)
            && v.x.hypot(v.y) <= 0.025
            && settled(layer, t, spec)
        {
            // Template instantiation scales both axes uniformly to fit.
            // Older projects stored only a width-normalized delta.
            let width = match layer.params.get("fc_pass_canvas").map(|p| &p.value) {
                Some(ParamValue::Vec2(dim)) if (1.0..=16384.).contains(&dim.x) && (1.0..=16384.).contains(&dim.y) => {
                    f64::from(canvas.0).min(f64::from(canvas.1) * dim.x / dim.y)
                }
                _ => f64::from(canvas.0),
            };
            spec.transform.position.x += v.x * width;
            spec.transform.position.y += v.y * width;
        }
        if let Some(fit) = rows
            && let Some(ParamValue::Vec2(v)) = layer.params.get("fc_row_shift").map(|p| &p.value)
            && v.x.abs() <= 16384.
            && v.y.abs() <= 16384.
        {
            spec.transform.position.x += v.x * fit;
            spec.transform.position.y += v.y * fit;
        }
    }
    if effects.iter().any(|l| l.params.contains_key("fc_fitted_width")) {
        let _ = refit(effects, specs);
    }
    let mut carriers = effects.iter().filter(|e| e.params.contains_key("fc_text_group_position") && filmcraft_project::graphic::is_layer(e));
    let Some(carrier) = carriers.next() else { return };
    if carriers.next().is_some() {
        return;
    }
    let point = |key: &str| {
        let ParamValue::Vec2(v) = carrier.params.get(key)?.value_at(t) else { return None };
        (v.x.abs() <= 100_000. && v.y.abs() <= 100_000.).then_some(v)
    };
    let (Some(pos), Some(origin), Some(size)) = (point("fc_text_group_position"), point("fc_text_group_origin"), point("fc_text_group_canvas")) else { return };
    if size.x < 1. || size.y < 1. {
        return;
    }
    let fit = (f64::from(canvas.0) / size.x).min(f64::from(canvas.1) / size.y);
    let delta = Vec2::new((pos.x - origin.x) * fit, (pos.y - origin.y) * fit);
    for (layer, s) in effects.iter().filter(|e| filmcraft_project::graphic::is_layer(e)).zip(specs) {
        if matches!(s.content, LayerContent::Text(_)) || matches!(layer.params.get("fc_text_group_decoration").map(|p| &p.value), Some(ParamValue::Bool(true)))
        {
            let p = &mut s.transform.position;
            p.x += delta.x;
            p.y += delta.y;
        }
    }
}

// Use the evaluated glyphs and style runs. Overlapping selectors can
// cancel, round to zero or cover spaces. A uniform fade changes layer
// opacity alone, so the passes can stay registered during that fade.
fn settled(layer: &EffectInstance, t: Tick, spec: &LayerSpec) -> bool {
    let LayerContent::Text(src) = &spec.content else { return false };
    if src.text.len() > 2048 || src.text.chars().count() > 512 {
        return false;
    }
    super::character_frame(layer, t, spec).is_some_and(|frame| frame.content == spec.content)
}

#[test]
fn settled_uses_selector_window_and_sample_time() {
    use filmcraft_project::Param;
    let mut e = filmcraft_project::graphic::new_text_layer("X", Vec2::new(0., 0.), 50.);
    let evaluate = |layer: &EffectInstance, t| {
        let spec = filmcraft_project::graphic::eval_layer(layer, t, (800, 600)).unwrap();
        settled(layer, t, &spec)
    };
    assert!(!evaluate(&e, Tick::ZERO));
    let mut shift = Param::new(ParamValue::Float(0.));
    shift.put_keyframe(Tick::ZERO, ParamValue::Float(0.));
    shift.put_keyframe(Tick(100), ParamValue::Float(100.));
    e.params.insert("fc_char_0_0".into(), Param::new(ParamValue::Float(25.)));
    e.params.insert("fc_char_0_3".into(), shift);
    for (j, v) in [(1, 0.), (2, 100.), (4, 100.)] {
        e.params.insert(format!("fc_char_0_{j}"), Param::new(ParamValue::Float(v)));
    }
    assert!(!evaluate(&e, Tick(50)));
    assert!(evaluate(&e, Tick(99)));
    assert!(evaluate(&e, Tick(100)));
}

#[test]
fn fitted_pass_cancels_offsets_on_a_wide_canvas_only_after_scrambling() {
    use filmcraft_project::Param;
    let mut e = filmcraft_project::graphic::new_text_layer("ABC", Vec2::new(100., 60.), 50.);
    for (i, offset) in [(0, 5.), (1, -5.)] {
        for (j, v) in [(0, offset), (1, 0.), (2, 100.), (3, 0.), (4, 100.)] {
            e.params.insert(format!("fc_char_{i}_{j}"), Param::new(ParamValue::Float(v)));
        }
    }
    e.params.insert("fc_pass_shift".into(), Param::new(ParamValue::Vec2(Vec2::new(-0.005, 0.))));
    e.params.insert("fc_pass_canvas".into(), Param::new(ParamValue::Vec2(Vec2::new(800., 600.))));
    let x = |e: &EffectInstance| super::graphic_specs(std::slice::from_ref(e), Tick::ZERO, (1600, 600))[0].transform.position.x;
    assert_eq!(x(&e), 96.);
    e.params.insert("fc_char_1_0".into(), Param::new(ParamValue::Float(-2.)));
    assert_eq!(x(&e), 100.);
}
