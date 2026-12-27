use super::{EffectInstance, LayerContent, LayerSpec, ParamValue, Tick, Vec2};
use filmcraft_project::graphic::{LinearGradient, VectorGradient, is_layer};

pub(in crate::graphic_clip) fn side(width: f64, height: f64) -> f64 {
    (width / 24.).clamp(height * 0.32, height * 0.45)
}

pub(super) fn place(effects: &[EffectInstance], t: Tick, specs: &mut [LayerSpec]) {
    let Some(toggle) = effects.iter().find_map(|e| e.params.get("fc_corner_preview")) else { return };
    let enabled = matches!(toggle.value_at(t), ParamValue::Bool(true));
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut height = 0_f64;
    let mut opacity = 0_f32;
    let mut fringe = [None; 2];
    let spread = effects.iter().find_map(|e| e.params.get("fc_glitch_spread")).and_then(|v| v.value_at(t).as_f64()).filter(|v| v.is_finite());
    let mut separation = 0_f64;
    let mut activity = 0_f64;
    let mut edited = false;
    if enabled {
        for (e, s) in effects.iter().filter(|e| is_layer(e)).zip(specs.iter()) {
            if !s.enabled || s.transform.opacity <= 0. || !matches!(s.content, LayerContent::Text(_)) || !e.params.contains_key("fc_text_instance") {
                continue;
            }
            if let Some(ParamValue::Vec2(v)) = e.params.get("fc_pass_shift").map(|p| &p.value) {
                if v.x.abs() > 0.
                    && let Some(color) = s.appearance.fill
                {
                    // The registration vector points back to the base text,
                    // opposite the side occupied by the original color pass.
                    fringe[usize::from(v.x < 0.)] = Some(color);
                    if let Some(registered) = super::registration(e, t, s, spread) {
                        separation = separation.max(1. - registered);
                    }
                }
                // Offset passes affect the rim only. Including their ink
                // in the layout would move both squares outwards twice.
                continue;
            }
            if let LayerContent::Text(text) = &s.content
                && let Some(ParamValue::Text(original)) = e.params.get("fc_fitted_source").map(|p| &p.value)
            {
                edited |= *original != text.text;
            }
            let Some([l, top, r, b]) = super::super::text_ink_bounds(s) else { continue };
            bounds = [bounds[0].min(l), bounds[1].min(top), bounds[2].max(r), bounds[3].max(b)];
            height = height.max(b - top);
            opacity = opacity.max(s.transform.opacity);
            if let Some(registered) = super::registration(e, t, s, Some(100.)) {
                activity = activity.max(1. - registered);
            }
        }
    }
    let layers = || effects.iter().filter(|e| is_layer(e));
    let motion =
        layers().zip(specs.iter()).filter(|(_, s)| s.enabled && s.transform.opacity > 0.).find_map(|(e, _)| super::super::native_mask::plate_offset(e, t));
    let mut border = 0_f64;
    if enabled && (1.0..=16384.).contains(&height) {
        for (e, s) in layers().zip(specs.iter_mut()) {
            if s.enabled
                && s.transform.opacity > 0.
                && e.params.contains_key("fc_text_group_decoration")
                && e.params.contains_key("fc_vector_outline")
                && !s.appearance.strokes.is_empty()
            {
                border = border.max(refit_frame(e, s, t, bounds, height, edited).unwrap_or_default());
            }
        }
    }
    for (e, s) in layers().zip(specs) {
        if let Some(color) = e.params.get("fc_band_color").and_then(|v| v.value_at(t).as_color()) {
            s.appearance.fill = Some(color);
            continue;
        }
        let Some(ParamValue::Choice(index @ 0..=1)) = e.params.get("fc_corner_index").map(|p| &p.value) else { continue };
        let LayerContent::Shape(shape) = &mut s.content else { continue };
        if !enabled || !(1.0..=16384.).contains(&height) {
            s.enabled = false;
            continue;
        }
        // Keep the decoration proportional to the block on wide titles,
        // with a minimum and maximum relative to the row height.
        let side = side(bounds[2] - bounds[0], height);
        // The estimated inward smear belongs to the scramble, independently
        // of chromatic separation. Keep the exterior edge and height fixed.
        let extra = side * 0.1 * activity;
        shape.size = ((side + extra) as f32, side as f32);
        s.transform.scale = Vec2::new(1., 1.);
        s.transform.opacity *= opacity;
        s.transform.position = center(bounds, side, extra, *index);
        // The outline's matte clock is independent of character changes.
        // Suppress residual drift once the plate has parked. Blend out
        // over the last percent of travel to avoid a visible snap.
        let inset =
            motion.map_or_else(|| side * border.clamp(0., 1.), |fraction| fraction * (bounds[2] - bounds[0]) * ((fraction - 0.01) / 0.01).clamp(0., 1.));
        s.transform.position.x += if *index == 0 { -inset } else { inset };
        if let [Some(left), Some(right)] = fringe
            && let Some(fill) = s.appearance.fill
            && spread != Some(0.)
        {
            // Thin estimated rim, with the transient widening following
            // the same selector and spread control as the text passes.
            let edge = 0.05 + 0.05 * separation.min(2.) as f32;
            let width = shape.size.0 / (1. - 2. * edge);
            shape.size.0 = width;
            s.appearance.gradient = Some(split_ink(width, edge, [left, fill, right]));
        }
    }
}

// The imported frame was measured against the original title. Preserve
// its animated local cutouts and refit the outline and matte together to
// the edited block. The two square ornaments delimit the outside edges.
fn refit_frame(e: &EffectInstance, s: &mut LayerSpec, t: Tick, bounds: [f64; 4], height: f64, edited: bool) -> Option<f64> {
    use super::super::{layer_matrix, native_mask, xform};
    if s.transform.rotation != 0. || s.appearance.fill.is_some_and(|c| c[3] > 0.) {
        return None;
    }
    let masks = native_mask::at(e, t, s)?;
    let first = masks.first().filter(|m| m.outline)?;
    let matrix = xform(&layer_matrix(s));
    let (l, y, r, b) = first.path(&matrix).bounds()?;
    let (a, k) = frame_fit(bounds, height, [l, y, r, b].map(f64::from))?;
    // Sample actual alpha at the top edge, including subtraction and
    // group fades. A hidden frame must not displace a settled corner.
    let edge = if masks.len() == 1 {
        1.
    } else {
        let origin = (((l + r) * 0.5).floor() as i32, y.floor() as i32);
        native_mask::coverage(&masks[1..], &matrix, origin, 1, 1)?.a[0]
    };
    let mut visible = f64::from(edge * first.opacity * s.transform.opacity);
    for depth in 0..8 {
        let Some(opacity) = e.params.get(&format!("fc_nested_{depth}")) else { break };
        visible *= opacity.value_at(t).as_f64()? / 100.;
    }
    if !edited {
        return Some(visible);
    }
    // Resizing a path in its shape group should not resize its pen.
    // Compensate for the renderer's area-based stroke scale.
    // The horizontal gutter clears the side stroke. Keep the outer
    // edges of the horizontal strokes inside the fitted height.
    let pen = f64::from(super::super::stroke_extent(s) * super::super::xform_scale(&matrix));
    let k = fit_stroked_bounds(k, f64::from(r - l), f64::from(b - y), pen);
    let compensation = (k.x * k.y).sqrt() as f32;
    for stroke in &mut s.appearance.strokes {
        stroke.style.width /= compensation;
        for run in &mut stroke.runs {
            run.width /= compensation;
        }
    }
    let transform = &mut s.transform;
    transform.position = Vec2::new(a.x + (transform.position.x - a.x) * k.x, a.y + (transform.position.y - a.y) * k.y);
    transform.scale.x *= k.x;
    transform.scale.y *= k.y;
    Some(visible)
}
fn fit_stroked_bounds(k: Vec2, width: f64, height: f64, pen: f64) -> Vec2 {
    if pen > 0. && pen < 0.1 * (width * k.x).min(height * k.y) { Vec2::new(k.x + pen / width, k.y - 2. * pen / height) } else { k }
}

#[test]
fn edited_border_keeps_outer_height_and_preserves_unstroked_bounds() {
    let k = Vec2::new(0.5, 0.75);
    assert_eq!(fit_stroked_bounds(k, 400., 200., 0.), k);
    let next = fit_stroked_bounds(k, 400., 200., 2.);
    assert_eq!(next.y * 200. + 4., 150.);
    assert_eq!(next.x * 400., 202.);
}

fn frame_fit([l, top, r, b]: [f64; 4], height: f64, [x, y, right, bottom]: [f64; 4]) -> Option<(Vec2, Vec2)> {
    let width = r - l;
    let unit = side(width, height);
    let upper = center([l, top, r, b], unit, 0., 0);
    let lower = center([l, top, r, b], unit, 0., 1);
    let anchor = Vec2::new((x + right) * 0.5, (y + bottom) * 0.5);
    // Leave a margin around the ornaments, even at the peak of the
    // reveal. Use the same relative gutter as the fitted text rows.
    let span = unit + 2. * unit / 3.;
    let k = Vec2::new((upper.x - lower.x + span) / (right - x), (lower.y - upper.y + span) / (bottom - y));
    if !(0.4..=2.5).contains(&k.x) || !(0.4..=2.5).contains(&k.y) || (anchor.x - (l + r) * 0.5).abs() > unit || (anchor.y - (top + b) * 0.5).abs() > unit {
        return None;
    }
    Some((anchor, k))
}
#[test]
fn frame_tracks_corner_extents_and_rejects_small_accents() {
    let (pivot, k) = frame_fit([100., 70., 400., 200.], 60., [0., 50., 500., 220.]).unwrap();
    assert_eq!(pivot, Vec2::new(250., 135.));
    assert!((500. * k.x - 351.2).abs() < 1e-6);
    assert!((170. * k.y - 208.08).abs() < 1e-6);
    assert!(frame_fit([100., 70., 400., 200.], 60., [0., 0., 12., 12.]).is_none());
}

pub(super) fn soften_fringe(color: &mut [f32; 4]) {
    for c in &mut color[..3] {
        *c *= 0.5;
    }
}

fn split_ink(width: f32, edge: f32, [mut left, fill, mut right]: [[f32; 4]; 3]) -> LinearGradient {
    soften_fringe(&mut left);
    soften_fringe(&mut right);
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
fn center([l, top, r, b]: [f64; 4], side: f64, extra: f64, index: u32) -> Vec2 {
    let offset = (side - extra) * 0.5;
    if index == 0 { Vec2::new(r + offset, top - side * 1.2) } else { Vec2::new(l - offset, b + side * 1.2) }
}

#[test]
fn corner_centers_leave_seven_tenths_of_a_side_clear() {
    let ink = [10., 30., 100., 70.];
    assert_eq!(center(ink, 10., 0., 0), Vec2::new(105., 18.));
    assert_eq!(center(ink, 10., 0., 1), Vec2::new(5., 82.));
    assert_eq!(center(ink, 10., 1., 0).x + 5.5, 110.);
    assert_eq!(center(ink, 10., 1., 1).x - 5.5, 0.);
}

#[test]
fn estimated_rim_preserves_fill_and_alpha() {
    let fill = [0.4, 0.7, 0.1, 0.9];
    let ramp = split_ink(30., 0.05, [[1., 0., 0., 0.6], fill, [0., 1., 1., 0.7]]);
    let vector = ramp.vector.unwrap();
    assert_eq!(vector.stops[0].1, [0.5, 0., 0., 0.6]);
    assert_eq!(vector.stops[2].1, fill);
    assert_eq!(vector.stops[5].1, [0., 0.5, 0.5, 0.7]);
}
