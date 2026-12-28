//! Approximate group translation for recovered title tracks. Evaluate after
//! layer animation and pins so an edit never rewrites the underlying curves.
use super::{EffectInstance, LayerContent, LayerSpec, Tick, Vec2};
use filmcraft_project::ParamValue;
pub(super) mod corners;
mod drivers;

// The two lines share a block origin but have independent horizontal
// anchors. Measure the primary ink only: registering color copies must
// not move the title when a selector activates or CA is switched off.
fn fitted_anchor(rows: &[(usize, usize, &EffectInstance)], specs: &[LayerSpec], original: bool) -> Option<[Vec2; 2]> {
    let mut center = [None; 2];
    let (mut top, mut bottom) = (f64::INFINITY, f64::NEG_INFINITY);
    for &(index, row, layer) in rows {
        if layer.params.contains_key("fc_pass_shift") {
            continue;
        }
        let spec = specs.get(index)?;
        let LayerContent::Text(text) = &spec.content else { return None };
        if spec.transform.rotation != 0. || text.vertical || !text.runs.is_empty() || text.text.len() > 1024 {
            return None;
        }
        let [l, y, r, b] = if original {
            let ParamValue::Text(source) = &layer.params.get("fc_fitted_source")?.value else { return None };
            if source.len() > 1024 {
                return None;
            }
            let mut stored = spec.clone();
            let LayerContent::Text(t) = &mut stored.content else { return None };
            t.text.clone_from(source);
            super::text_ink_bounds(&stored)?
        } else {
            super::text_ink_bounds(spec)?
        };
        if center.get_mut(row)?.replace((l + r) * 0.5).is_some() {
            return None;
        }
        top = top.min(y);
        bottom = bottom.max(b);
    }
    let mid = (top + bottom) * 0.5;
    Some([Vec2::new(center[0]?, mid), Vec2::new(center[1]?, mid)])
}

// The initial width fit estimates the gutter as half the smaller
// height. Where the title has matching corner decoration, use its side
// as the spacing unit. Adjust only near the original estimated gap.
fn fit_corner_gap(effects: &[EffectInstance], rows: &[(usize, usize, &EffectInstance)], specs: &mut [LayerSpec], t: Tick) -> Option<()> {
    let mut primary = [None; 2];
    for &(i, row, layer) in rows {
        if layer.params.contains_key("fc_pass_shift") {
            continue;
        }
        if specs[i].transform.rotation != 0. || primary[row].replace(super::text_ink_bounds(&specs[i])?).is_some() {
            return None;
        }
    }
    let [l, top, r, base] = primary[0]?;
    let [x, next, right, bottom] = primary[1]?;
    let (a, b) = (base - top, bottom - next);
    let estimated = a.min(b) * 0.5;
    let side = corners::row_gap(effects, specs, t, corners::side((r - l).max(right - x), a.max(b)));
    if (next - base - estimated).abs() > estimated * 0.1 || (side - estimated).abs() > estimated * 0.2 {
        return None;
    }
    let half = (side - estimated) * 0.5;
    for &(i, row, _) in rows {
        specs[i].transform.position.y += if row == 0 { -half } else { half };
    }
    Some(())
}

// On edited two-line titles, apply the same common-width constraint at
// evaluation time. Never rewrite position, size, masks or animation keys.
// Measure using the original point sizes so manual size edits survive.
fn refit(effects: &[EffectInstance], specs: &mut [LayerSpec], t: Tick) -> Option<()> {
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
        if effects.iter().any(|e| e.params.contains_key("fc_corner_preview")) && rows.iter().any(|(_, _, e)| e.params.contains_key("fc_width_follower")) {
            return fit_corner_gap(effects, &rows, specs, t);
        }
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
    // A width-linked row follows the edited leader in either direction.
    // Do not shrink the leader before the published group scale applies.
    let follower = rows.iter().find(|(_, _, e)| e.params.contains_key("fc_width_follower")).map(|x| x.1);
    let original_anchor = follower.and_then(|_| fitted_anchor(&rows, specs, true));
    let (wide, ratio) = if let Some(i) = follower {
        let k = widths[1 - i] / widths[i];
        if !(0.5..=2.).contains(&k) {
            return None;
        }
        (i, k)
    } else {
        shrink(widths)?
    };
    for &(i, row, _) in &rows {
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
    if follower.is_some() {
        // Enlargement can bring the upper row into the lower row. Use
        // the same gutter as the original block where recoverable.
        let mut extent = [[f64::INFINITY, f64::NEG_INFINITY]; 2];
        for &(i, row, _) in &rows {
            let [_, top, _, bottom] = super::text_ink_bounds(&specs[i])?;
            extent[row][0] = extent[row][0].min(top);
            extent[row][1] = extent[row][1].max(bottom);
        }
        let [[top, base], [next, end]] = extent;
        let gap = corners::row_gap(effects, specs, t, (base - top).min(end - next) / 3.);
        let lift = base + gap - next;
        if top < next && lift > 0. && lift <= (base - top).max(end - next) {
            for &(i, row, _) in &rows {
                if row == 0 {
                    specs[i].transform.position.y -= lift;
                }
            }
        }
        if let Some(before) = original_anchor
            && let Some(after) = fitted_anchor(&rows, specs, false)
        {
            for (i, row, _) in rows {
                let delta = before[row] - after[row];
                specs[i].transform.position = specs[i].transform.position + delta;
            }
        }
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

#[test]
fn fitted_edit_keeps_block_origin_and_color_pass_offsets() {
    use filmcraft_project::Param;
    let mut effects = Vec::new();
    for (row, dx) in [(0, 0.), (1, 0.), (0, 4.)] {
        let mut e = filmcraft_project::graphic::new_text_layer(if row == 0 { "WID" } else { "WIDE" }, Vec2::new(320. + dx, 160. + row as f64 * 45.), 60.);
        e.params.insert("fc_fitted_width".into(), Param::new(ParamValue::Bool(true)));
        e.params.insert("fc_fitted_row".into(), Param::new(ParamValue::Choice(row)));
        e.params.insert("fc_fitted_source".into(), Param::new(ParamValue::Text("WIDE".into())));
        if row == 0 {
            e.params.insert("fc_width_follower".into(), Param::new(ParamValue::Bool(true)));
        }
        if dx != 0. {
            e.params.insert("fc_pass_shift".into(), Param::new(ParamValue::Vec2(Vec2::new(-0.005, 0.))));
        }
        effects.push(e);
    }
    let mut specs: Vec<_> = effects.iter().map(|e| filmcraft_project::graphic::eval_layer(e, Tick::ZERO, (800, 600)).unwrap()).collect();
    let rows = [(0, 0, &effects[0]), (1, 1, &effects[1]), (2, 0, &effects[2])];
    let original = fitted_anchor(&rows, &specs, true).unwrap();
    refit(&effects, &mut specs, Tick::ZERO).unwrap();
    let edited = fitted_anchor(&rows, &specs, false).unwrap();
    for i in 0..2 {
        let d = original[i] - edited[i];
        assert!(d.x.hypot(d.y) < 0.1);
    }
    let offset = specs[2].transform.position - specs[0].transform.position;
    assert!((offset.x - 4.).abs() < 0.1 && offset.y.abs() < 0.1);
}

// A local width response modifies the animated scale about the authored
// anchor. No expression text or script engine is required during playback.
fn width_factor(curve: &[f64; 17], ratio: f64) -> Option<f64> {
    if !(0.25..=4.).contains(&ratio) || curve[8] != 1. || curve.iter().any(|x| !x.is_finite() || *x <= 0.) {
        return None;
    }
    let x = ratio.log2() * 4. + 8.;
    let i = (x as usize).min(15);
    // A width cap scales as 1/width. Preserve the constant pixel width
    // between samples instead of introducing a periodic overshoot.
    let f = if (curve[i] / curve[i + 1] - 2f64.powf(0.25)).abs() < 1e-9 {
        curve[i] * 2f64.powf((i as f64 - 8.) / 4.) / ratio
    } else {
        curve[i] + (curve[i + 1] - curve[i]) * (x - i as f64)
    };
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
    assert!((width_factor(&curve, 1.35).unwrap() * 1.35 - 1.).abs() < 1e-10);
}

#[test]
fn authored_width_precedes_estimated_row_room() {
    use filmcraft_project::{Param, graphic};
    let mut layer = graphic::new_text_layer("WIDER", Vec2::new(320., 180.), 50.);
    for key in ["fc_width_source", "fc_row_source"] {
        layer.params.insert(key.into(), Param::new(ParamValue::Text("WIDE".into())));
    }
    layer.params.insert("fc_row_room".into(), Param::new(ParamValue::Float(1.)));
    let curve: [f64; 17] = std::array::from_fn(|i| (2. * 2f64.powf((8. - i as f64) / 4.)).min(1.));
    layer.params.insert("fc_width_curve".into(), Param::new(ParamValue::Text(serde_json::to_string(&curve).unwrap())));
    let mut s = graphic::eval_layer(&layer, Tick::ZERO, (640, 360)).unwrap();
    let scale = s.transform.scale;
    fit_edited_row(&layer, &mut s).unwrap();
    assert_eq!(s.transform.scale, scale);
    layer.params.remove("fc_width_curve");
    fit_edited_row(&layer, &mut s).unwrap();
    assert!(s.transform.scale.x < scale.x);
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
    // A measured expression already constrains the edited row. Applying
    // the guessed room a second time can shrink a valid authored result.
    let constrained = respond(layer, &mut edited).is_some();
    let [x, y, right, bottom] = super::text_ink_bounds(&edited)?;
    let ratio = if constrained { 1. } else { (((r - l) * room) / (right - x)).min(1.) };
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
    let spread = effects.iter().find_map(|l| l.params.get("fc_glitch_spread")).and_then(|p| p.value_at(t).as_f64()).filter(|v| v.is_finite());
    let switches = effects.iter().find(|e| e.params.keys().any(|k| k.starts_with("fc_switch_")));
    let mut registered = Vec::new();
    for (index, (layer, spec)) in effects.iter().filter(|e| filmcraft_project::graphic::is_layer(e)).zip(specs.iter_mut()).enumerate() {
        if let Some(owner) = switches {
            for (key, p) in &owner.params {
                if let Some(id) = key.strip_prefix("fc_switch_")
                    && let Some(required) = layer.params.get(&format!("fc_requires_{id}"))
                    && required.value != p.value_at(t)
                {
                    spec.enabled = false;
                }
            }
        }
        if layer.params.contains_key("fc_case_switch")
            && let LayerContent::Text(text) = &mut spec.content
        {
            restore_case(text);
        }
        if rows.is_none() || fit_edited_row(layer, spec).is_none() {
            let _ = respond(layer, spec);
        }
        if let Some(ParamValue::Vec2(v)) = layer.params.get("fc_pass_shift").map(|p| &p.value)
            && v.x.hypot(v.y) <= 0.025
            && let Some(registration) = registration(layer, t, spec, spread)
        {
            // Template instantiation scales both axes uniformly to fit.
            // Older projects stored only a width-normalized delta.
            let width = match layer.params.get("fc_pass_canvas").map(|p| &p.value) {
                Some(ParamValue::Vec2(dim)) if (1.0..=16384.).contains(&dim.x) && (1.0..=16384.).contains(&dim.y) => {
                    f64::from(canvas.0).min(f64::from(canvas.1) * dim.x / dim.y)
                }
                _ => f64::from(canvas.0),
            };
            spec.transform.position.x += v.x * width * registration;
            spec.transform.position.y += v.y * width * registration;
            if spread.is_some_and(|p| p > 0.) && layer.params.contains_key("fc_fitted_width") && layer.params.contains_key("fc_char_0_0") && v.x != 0. {
                registered.push((index, v.x.signum(), registration.clamp(0., 1.)));
            }
        }
        if let Some(fit) = rows
            && let Some(ParamValue::Vec2(v)) = layer.params.get("fc_row_shift").map(|p| &p.value)
            && v.x.abs() <= 16384.
            && v.y.abs() <= 16384.
        {
            if let Some(scale) = layer.params.get("fc_row_fit").and_then(|p| p.value.as_f64()).filter(|v| (0.01..1.).contains(v))
                && let Some([x, y, r, b]) = super::text_ink_bounds(spec)
            {
                let center = Vec2::new((x + r) * 0.5, (y + b) * 0.5);
                spec.transform.position = center + (spec.transform.position - center) * scale;
                spec.transform.scale.x *= scale;
                spec.transform.scale.y *= scale;
            }
            spec.transform.position.x += v.x * fit;
            spec.transform.position.y += v.y * fit;
        }
    }
    if effects.iter().any(|l| l.params.contains_key("fc_fitted_width")) {
        let _ = refit(effects, specs, t);
    }
    drivers::apply(effects, t, canvas, specs);
    estimated_transform(effects, t, canvas, specs);
    corners::place(effects, t, canvas, specs);
    if let Some(percent) = spread.filter(|v| *v > 0.) {
        fitted_fringe(&registered, specs, percent);
        corners::fading_ink(effects, specs, t);
    }
    super::panel::layout(effects, t, canvas, specs);
    let mut carriers = effects.iter().filter(|e| e.params.contains_key("fc_text_group_position") && filmcraft_project::graphic::is_layer(e));
    let Some(carrier) = carriers.next() else { return };
    if carriers.next().is_some() {
        return;
    }
    let Some(delta) = group_delta(carrier, t, canvas) else { return };
    let linked = carrier.params.contains_key("fc_linked_zoom");
    for (layer, s) in effects.iter().filter(|e| filmcraft_project::graphic::is_layer(e)).zip(specs) {
        if linked {
            if layer.params.contains_key("fc_linked_transform") {
                let tr = &mut s.transform;
                tr.position = tr.position + delta;
            }
        } else if matches!(s.content, LayerContent::Text(_))
            || matches!(layer.params.get("fc_text_group_decoration").map(|p| &p.value), Some(ParamValue::Bool(true)))
        {
            let p = &mut s.transform.position;
            p.x += delta.x;
            p.y += delta.y;
        }
    }
}

fn group_delta(carrier: &EffectInstance, t: Tick, canvas: (u32, u32)) -> Option<Vec2> {
    let point = |key: &str| {
        let ParamValue::Vec2(v) = carrier.params.get(key)?.value_at(t) else { return None };
        (v.x.abs() <= 100_000. && v.y.abs() <= 100_000.).then_some(v)
    };
    let (Some(pos), Some(origin), Some(size)) = (point("fc_text_group_position"), point("fc_text_group_origin"), point("fc_text_group_canvas")) else {
        return None;
    };
    if size.x < 1. || size.y < 1. {
        return None;
    }
    let fit = (f64::from(canvas.0) / size.x).min(f64::from(canvas.1) / size.y);
    Some(Vec2::new((pos.x - origin.x) * fit, (pos.y - origin.y) * fit))
}

// Registration cancels the original pass displacement as the selector
// releases. Crossfade to a thin chromatic edge as the passes register.
// Apply it after fitting so the fringe cannot resize or recenter the title.
fn fitted_fringe(registered: &[(usize, f64, f64)], specs: &mut [LayerSpec], percent: f64) {
    if !percent.is_finite() || percent <= 0. {
        return;
    }
    let strength = percent.clamp(0., 200.) / 100.;
    // A displacement in the fitted composition has the same pixel width
    // on both rows, regardless of their individual font sizes.
    let mut height = 0_f64;
    let mut passes = Vec::new();
    for &(index, direction, registration) in registered {
        let spec = &specs[index];
        if !spec.enabled || spec.transform.rotation != 0. {
            continue;
        }
        let Some([_, top, _, bottom]) = super::text_ink_bounds(spec) else { continue };
        height = height.max(bottom - top);
        passes.push((index, direction, registration));
    }
    let edge = height * 0.049 * strength;
    for (index, direction, registration) in passes {
        let spec = &mut specs[index];
        // The stored vector points toward registration, not toward the rim.
        spec.transform.position.x -= direction * edge * registration;
        if let Some(color) = &mut spec.appearance.fill {
            corners::soften_fringe(color);
            // Cap the secondary channel on bright two-channel rims
            // without altering the primary paint or stored control.
            let secondary = color[1].min(color[2]);
            color[1] -= (secondary - color[0]).max(0.) * 0.13;
        }
    }
}

// Attenuate the estimated color separation as the selector releases
// characters. Older projects retain their binary pass registration.
fn registration(layer: &EffectInstance, t: Tick, spec: &LayerSpec, spread: Option<f64>) -> Option<f64> {
    let Some(percent) = spread else {
        return settled(layer, t, spec).then_some(1.);
    };
    let LayerContent::Text(src) = &spec.content else {
        return None;
    };
    if src.text.len() > 2048 || src.text.is_empty() {
        return None;
    }
    let frame = super::character_frame(layer, t, spec)?;
    let LayerContent::Text(result) = &frame.content else {
        return None;
    };
    let (mut count, mut changed) = (0, 0);
    for (a, b) in src.text.chars().zip(result.text.chars()) {
        if !a.is_whitespace() {
            count += 1;
            // A missing substitution reserves layout space but contributes
            // no colored ink to the visible separation.
            changed += i32::from(a != b && !b.is_whitespace());
        }
    }
    let fraction = f64::from(changed) / f64::from(count.max(1));
    Some(1. - fraction * percent.clamp(0., 200.) / 100.)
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
    e.params.insert("fc_glitch_spread".into(), Param::new(ParamValue::Float(50.)));
    assert_eq!(x(&e), 98.);
    e.params.insert("fc_glitch_spread".into(), Param::new(ParamValue::Float(0.)));
    assert_eq!(x(&e), 96.);
}

#[test]
fn invisible_substitutions_do_not_drive_glitch_separation() {
    use filmcraft_project::Param;
    let mut e = filmcraft_project::graphic::new_text_layer("AB", Vec2::new(0., 0.), 60.);
    for (j, v) in [(0, -33.), (1, 0.), (2, 100.), (3, 0.), (4, 100.), (7, 2.)] {
        e.params.insert(format!("fc_char_0_{j}"), Param::new(ParamValue::Float(v)));
    }
    // A maps to a space, B to an exclamation mark.
    let spec = filmcraft_project::graphic::eval_layer(&e, Tick::ZERO, (800, 600)).unwrap();
    assert_eq!(registration(&e, Tick::ZERO, &spec, Some(100.)), Some(0.5));
}

#[test]
fn settled_fringe_is_symmetric_and_respects_visibility_and_spread() {
    use filmcraft_project::Param;
    let mut layer = filmcraft_project::graphic::new_text_layer("ABC", Vec2::new(100., 60.), 50.);
    layer.params.insert("fc_fitted_width".into(), Param::new(ParamValue::Bool(true)));
    layer.params.insert("fc_char_0_0".into(), Param::new(ParamValue::Float(0.)));
    let mut source = filmcraft_project::graphic::eval_layer(&layer, Tick::ZERO, (800, 600)).unwrap();
    source.appearance.fill = Some([1., 0., 0., 0.8]);
    let sample = |sign, enabled, spread| {
        let mut out = source.clone();
        out.enabled = enabled;
        fitted_fringe(&[(0, sign, 1.)], std::slice::from_mut(&mut out), spread);
        out
    };
    let left = sample(1., true, 35.);
    let right = sample(-1., true, 35.);
    let x = source.transform.position.x;
    assert!(left.transform.position.x < x && right.transform.position.x > x);
    assert!((left.transform.position.x + right.transform.position.x - 2. * x).abs() < 0.001);
    assert_eq!(left.appearance.fill, Some([0.5, 0., 0., 0.8]));
    assert_eq!(sample(1., false, 35.).transform.position, source.transform.position);
    assert_eq!(sample(1., true, 0.).transform.position, source.transform.position);
    assert_eq!(sample(1., true, 0.).appearance.fill, source.appearance.fill);
}

#[test]
fn fitted_rim_has_one_width_and_fades_as_passes_separate() {
    let sample = |size| {
        let layer = filmcraft_project::graphic::new_text_layer("HH", Vec2::new(0., 0.), size);
        filmcraft_project::graphic::eval_layer(&layer, Tick::ZERO, (800, 600)).unwrap()
    };
    let mut specs = [sample(60.), sample(30.), sample(30.), sample(30.)];
    let x = specs[0].transform.position.x;
    fitted_fringe(&[(0, 1., 1.), (1, 1., 1.), (2, 1., 0.5), (3, 1., 0.)], &mut specs, 35.);
    let [full, small, half, off] = specs.map(|s| x - s.transform.position.x);
    assert!(full > 0.);
    assert_eq!(full, small);
    assert!((half * 2. - full).abs() < 1e-6);
    assert_eq!(off, 0.);
}

fn ratio(layer: &EffectInstance, key: &str, base: &str, t: Tick) -> Option<f64> {
    let value = layer.params.get(key)?.value_at(t).as_f64()?;
    let origin = layer.params.get(base)?.value.as_f64()?;
    (origin > 0. && value >= 0. && value.is_finite()).then(|| (value / origin).min(16.))
}

pub(super) fn animation_time(effects: &[EffectInstance], t: Tick) -> Tick {
    if let Some(owner) = effects.iter().find(|e| e.params.contains_key("fc_output_frame_ticks"))
        && let Some(source) = owner.params.get("fc_source_frame_ticks").and_then(|v| v.value.as_f64())
        && let Some(output) = owner.params.get("fc_output_frame_ticks").and_then(|v| v.value.as_f64())
    {
        return picture_time(t, source, output);
    }
    if let Some(owner) = effects.iter().find(|e| e.params.contains_key("fc_animation_rate"))
        && let Some(rate) = ratio(owner, "fc_animation_rate", "fc_animation_rate_base", t)
        && let Some(end) = owner.params.get("fc_clock_end").and_then(|p| p.value.as_f64())
    {
        return edge_clock(t, rate, end);
    }
    t
}

// Use the source picture covering most of the output interval. If the
// source changes at its exact midpoint, keep the earlier picture. This
// only samples the graphic, never the monitor clock or playhead.
fn picture_time(t: Tick, source: f64, output: f64) -> Tick {
    let second = filmcraft_time::TICKS_PER_SECOND as f64;
    if t.0 <= 0 || output >= source || ![source, output].iter().all(|v| v.fract() == 0. && (second / 240.0..=second).contains(v)) {
        return t;
    }
    let source = source as i128;
    let center = i128::from(t.0) + (output as i128 - 1) / 2;
    Tick(i64::try_from(center / source * source).unwrap_or(t.0))
}

#[test]
fn sample_slow_pictures_without_advancing_the_source_at_midpoint_ties() {
    let second = filmcraft_time::TICKS_PER_SECOND;
    let src = second / 24;
    let dst = second / 30;
    let get = |n| picture_time(Tick(n * dst), src as f64, dst as f64).0 / src;
    assert_eq!((0..10i64).map(get).collect::<Vec<_>>(), [0, 1, 1, 2, 3, 4, 5, 5, 6, 7]);
    assert_eq!(get(239), 191);
    for malformed in [0., f64::INFINITY, f64::NAN, 0.5, src as f64] {
        assert_eq!(picture_time(Tick(77), src as f64, malformed), Tick(77));
    }
    assert_eq!(picture_time(Tick(77), dst as f64, src as f64), Tick(77));
}

// Change the entrance and exit rate symmetrically. Preserve the original
// endpoints and midpoint so a faster intro cannot exhaust the source.
fn edge_clock(t: Tick, rate: f64, end: f64) -> Tick {
    let x = t.0 as f64;
    if !(x > 0. && x < end && end.is_finite()) || rate == 1. {
        return t;
    }
    let d = x.min(end - x);
    let k = rate.clamp(0.01, 16.);
    let mapped = d * k / (1. + (k - 1.) * 2. * d / end);
    Tick(if x <= end * 0.5 { mapped } else { end - mapped }.round() as i64)
}

#[test]
fn speed_edits_keep_both_transitions_on_the_clip() {
    for k in [0.1, 1., 2.5, 16.] {
        let f = |x| edge_clock(Tick(x), k, 1000.).0;
        assert_eq!([f(0), f(500), f(1000)], [0, 500, 1000]);
        assert!((0..1000).all(|i| f(i) <= f(i + 1)));
        assert_eq!(f(80) + f(920), 1000);
    }
    assert!(edge_clock(Tick(80), 2., 1000.).0 > 80);
}

fn art_transform(effects: &[EffectInstance], t: Tick) -> Option<(&EffectInstance, bool, bool, f64)> {
    let owner = effects.iter().find(|e| {
        ["fc_art_flip_x", "fc_art_flip_y", "fc_linked_zoom", "fc_title_zoom", "fc_chromatic", "fc_motion_angle"].iter().any(|k| e.params.contains_key(*k))
    })?;
    let on = |k: &str| matches!(owner.params.get(k).map(|p| p.value_at(t)), Some(ParamValue::Bool(true)));
    let fx = on("fc_art_flip_x") != on("fc_art_flip_x_base");
    let fy = on("fc_art_flip_y") != on("fc_art_flip_y_base");
    let zoom = ratio(owner, "fc_linked_zoom", "fc_linked_zoom_base", t).or_else(|| ratio(owner, "fc_title_zoom", "fc_title_zoom_base", t)).unwrap_or(1.);
    Some((owner, fx, fy, zoom))
}

fn scoped(owner: &EffectInstance, e: &EffectInstance, fx: bool, fy: bool, zoom: f64, art: bool) -> (bool, bool, f64) {
    let x = if owner.params.contains_key("fc_art_flip_x_scoped") { e.params.contains_key("fc_art_flip_x_member") } else { art };
    let y = if owner.params.contains_key("fc_art_flip_y_scoped") { e.params.contains_key("fc_art_flip_y_member") } else { art };
    let z = if owner.params.contains_key("fc_linked_zoom") && !e.params.contains_key("fc_linked_transform") { 1. } else { zoom };
    (fx && x, fy && y, z)
}

fn zoom_pivot(owner: &EffectInstance, canvas: (u32, u32), center: Vec2) -> Vec2 {
    if owner.params.contains_key("fc_linked_zoom")
        && let Some(origin) = owner.params.get("fc_text_group_origin").and_then(|p| p.value.as_vec2())
        && let Some(size) = owner.params.get("fc_text_group_canvas").and_then(|p| p.value.as_vec2())
        && size.x >= 1.
        && size.y >= 1.
        && origin.x.abs() <= 100000.
        && origin.y.abs() <= 100000.
    {
        return center + (origin - size * 0.5) * (f64::from(canvas.0) / size.x).min(f64::from(canvas.1) / size.y);
    }
    center
}
pub(super) fn mask_view(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), spec: &LayerSpec, layer: &EffectInstance, depth: usize) -> super::Affine {
    let motion = effects
        .iter()
        .find(|e| e.params.contains_key("fc_motion_canvas"))
        .and_then(|owner| drivers::correction_at(owner, layer, t, canvas, depth))
        .map_or(super::Affine::IDENTITY, |v| v.0);
    let Some((owner, fx, fy, zoom)) = art_transform(effects, t) else { return motion };
    let shape = matches!(spec.content, LayerContent::Shape(_));
    let center = Vec2::new(f64::from(canvas.0) * 0.5, f64::from(canvas.1) * 0.5);
    let (fx, fy, zoom) = scoped(owner, layer, fx, fy, zoom, shape);
    let pivot = zoom_pivot(owner, canvas, center);
    let mut matrix = super::Affine::motion(pivot, Vec2::new(zoom, zoom), 0., pivot).then_apply(&motion);
    if layer.params.contains_key("fc_flip_pivot") {
        if let Some((m, _)) = drivers::reflection(layer, t, canvas, fx, fy) {
            matrix = m.then_apply(&matrix);
        }
    } else if fx || fy {
        matrix = super::Affine::motion(center, Vec2::new(if fx { -1. } else { 1. }, if fy { -1. } else { 1. }), 0., center).then_apply(&matrix);
    }
    if owner.params.contains_key("fc_linked_zoom")
        && layer.params.contains_key("fc_linked_transform")
        && let Some(d) = group_delta(owner, t, canvas)
    {
        matrix = super::Affine::translate(d.x, d.y).then_apply(&matrix);
    }
    matrix
}

fn estimated_transform(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), specs: &mut [LayerSpec]) {
    let Some((owner, fx, fy, zoom)) = art_transform(effects, t) else {
        return;
    };
    let on = |k: &str| matches!(owner.params.get(k).map(|p| p.value_at(t)), Some(ParamValue::Bool(true)));
    let angle = owner
        .params
        .get("fc_motion_angle")
        .and_then(|v| v.value_at(t).as_f64())
        .zip(owner.params.get("fc_motion_angle_base").and_then(|v| v.value.as_f64()))
        .map_or(0., |(x, y)| x - y);
    let center = Vec2::new(f64::from(canvas.0) * 0.5, f64::from(canvas.1) * 0.5);
    for (e, s) in effects.iter().filter(|e| filmcraft_project::graphic::is_layer(e)).zip(specs) {
        let text = matches!(s.content, LayerContent::Text(_));
        if text && e.params.contains_key("fc_pass_shift") && owner.params.contains_key("fc_chromatic") && !on("fc_chromatic") {
            s.enabled = false;
        }
        // A full-frame panel light stays in canvas space as the foreground
        // changes direction. Keep the authored transform and common zoom.
        let fixed = (fx || fy) && super::panel::fixed_backdrop(e, t, s, canvas);
        let (fx, fy, zoom) = scoped(owner, e, fx, fy, zoom, !text && !fixed);
        let tr = &mut s.transform;
        if zoom != 1. {
            let pivot = zoom_pivot(owner, canvas, center);
            tr.position = pivot + (tr.position - pivot) * zoom;
            tr.scale.x *= zoom;
            tr.scale.y *= zoom;
        }
        if (text || fixed) && !fx && !fy {
            continue;
        }
        if angle != 0.
            && angle.is_finite()
            && let Some(p) = e.params.get("position").filter(|p| p.is_animated())
            && let ParamValue::Vec2(end) = p.value_at(Tick(i64::MAX))
        {
            let (sin, cos) = angle.to_radians().sin_cos();
            let d = tr.position - end;
            tr.position = end + Vec2::new(d.x * cos - d.y * sin, d.x * sin + d.y * cos);
        }
        if e.params.contains_key("fc_flip_pivot") {
            if let Some((m, axis)) = drivers::reflection(e, t, canvas, fx, fy) {
                tr.position = m.apply(tr.position);
                if fx {
                    tr.scale.x *= -1.;
                }
                if fy {
                    tr.scale.y *= -1.;
                }
                if fx != fy {
                    tr.rotation = axis - tr.rotation;
                }
            }
            continue;
        }
        if fx {
            tr.position.x = 2. * center.x - tr.position.x;
            tr.scale.x *= -1.;
        }
        if fy {
            tr.position.y = 2. * center.y - tr.position.y;
            tr.scale.y *= -1.;
        }
        if fx != fy {
            tr.rotation *= -1.;
        }
    }
}

// Display faces sometimes map both cases to the same outlines. Only
// substitute lowercase spans when mixed case was explicitly requested.
// The source characters, selected font and uppercase shapes are preserved.
fn restore_case(text: &mut super::TextProps) {
    if text.caps != 0 || !text.runs.is_empty() || text.text.len() > 1024 || !text.text.bytes().any(|v| v.is_ascii_lowercase()) {
        return;
    }
    let mut probe = text.clone();
    probe.size = 64.;
    let outline = |v: &mut super::TextProps, s: &str| {
        v.text = s.to_string();
        let glyphs = super::text_layout(v);
        super::render::layout_path(&glyphs, &super::xform(&super::Affine::IDENTITY)).contours
    };
    let lower = outline(&mut probe, "aeg");
    if lower.is_empty() || lower != outline(&mut probe, "AEG") {
        return;
    }
    let mut start = None;
    for (i, c) in text.text.bytes().chain([0]).enumerate() {
        if c.is_ascii_lowercase() {
            start.get_or_insert(i);
        } else if let Some(a) = start.take() {
            text.runs.push((
                a..i,
                filmcraft_project::graphic_design::CharStyle {
                    font: Some(filmcraft_text::fonts::DEFAULT_FAMILY.into()),
                    font_style: Some("Bold".into()),
                    ..Default::default()
                },
            ));
        }
    }
}

#[test]
fn expression_transform_preserves_unrelated_layers_and_uses_the_authored_pivot() {
    use filmcraft_project::{
        Param,
        graphic::{new_shape_layer, new_text_layer},
    };
    let mut owner = new_text_layer("Cap", Vec2::new(100., 90.), 24.);
    for (key, x, y) in [("fc_text_group_origin", 80., 50.), ("fc_text_group_position", 90., 55.), ("fc_text_group_canvas", 400., 200.)] {
        owner.params.insert(key.into(), Param::new(ParamValue::Vec2(Vec2::new(x, y))));
    }
    for (key, n) in [("fc_linked_zoom_base", 50.), ("fc_linked_zoom", 100.)] {
        owner.params.insert(key.into(), Param::new(ParamValue::Float(n)));
    }
    let outer = new_shape_layer(0, Vec2::new(60., 40.), Vec2::new(50., 20.), vec![]);
    let mut child = outer.clone();
    child.params.insert("fc_linked_transform".into(), Param::new(ParamValue::Bool(true)));
    let layers = [owner, child, outer];
    let specs = super::graphic_specs(&layers, Tick::ZERO, (400, 200));
    let mask = |i: usize| mask_view(&layers, Tick::ZERO, (400, 200), &specs[i], &layers[i], 0);
    assert_eq!(mask(1).apply(Vec2::new(80., 50.)), Vec2::new(90., 55.));
    assert_eq!(mask(2).apply(Vec2::new(80., 50.)), Vec2::new(80., 50.));
    let pivot = Vec2::new(80., 50.);
    assert_eq!(specs[0].transform.position, Vec2::new(100., 90.));
    assert_eq!(specs[1].transform.position, Vec2::new(90., 55.) + (specs[2].transform.position - pivot) * 2.);
    assert_eq!(specs[1].transform.scale.x, 2. * specs[2].transform.scale.x);
}

#[test]
fn estimated_art_flip_reflects_shapes_only_and_keeps_default_layout() {
    use filmcraft_project::{
        Param,
        graphic::{new_shape_layer, new_text_layer},
    };
    let mut head = new_text_layer("Mixed", Vec2::new(100., 90.), 24.);
    head.params.insert("fc_art_flip_x".into(), Param::new(ParamValue::Bool(false)));
    let mut layers = [head, new_shape_layer(0, Vec2::new(60., 40.), Vec2::new(50., 20.), vec![])];
    let original = super::graphic_specs(&layers, Tick::ZERO, (400, 200));
    layers[0].params.insert("fc_art_flip_x".into(), Param::new(ParamValue::Bool(true)));
    let edited = super::graphic_specs(&layers, Tick::ZERO, (400, 200));
    assert_eq!(original[0].transform.position, edited[0].transform.position);
    assert_eq!(edited[1].transform.position, Vec2::new(340., 40.));
    assert_eq!(edited[1].transform.scale.x, -original[1].transform.scale.x);
}

#[test]
fn opacity_switch_hides_only_matching_layers() {
    use filmcraft_project::{Param, graphic::new_text_layer};
    let text = new_text_layer("Ink", Vec2::new(20., 50.), 16.);
    let mut layers = [text.clone(), text.clone(), text];
    layers[0].params.insert("fc_switch_a".into(), Param::new(ParamValue::Bool(true)));
    for (i, value) in [(1, true), (2, false)] {
        layers[i].params.insert("fc_requires_a".into(), Param::new(ParamValue::Bool(value)));
    }
    let flags = |rows: &[EffectInstance]| super::graphic_specs(rows, Tick::ZERO, (400, 200)).into_iter().map(|s| s.enabled).collect::<Vec<_>>();
    assert_eq!(flags(&layers), [true, true, false]);
    layers[0].params.insert("fc_switch_a".into(), Param::new(ParamValue::Bool(false)));
    assert_eq!(flags(&layers), [true, false, true]);
}
