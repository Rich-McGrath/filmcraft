use super::super::native_mask::{PlateMotion, plate_offset};
use super::{EffectInstance, LayerContent, LayerSpec, ParamValue, Tick, Vec2};
use filmcraft_project::graphic::{LinearGradient, VectorGradient, is_layer};

pub(in crate::graphic_clip) fn side(width: f64, height: f64) -> f64 {
    (width / 24.).clamp(height * 0.32, height * 0.45)
}

// The base cutouts retain their original swatch link even when painting
// with the frame stroke. Follow the two copies' shared animated opacity,
// including their trim and parent fades. Never guess from the paint
// value or from whichever chromatic copy happens to be enabled first.
fn ornament_pass<'a>(effects: &'a [EffectInstance], specs: &'a [LayerSpec], t: Tick) -> Option<(&'a EffectInstance, &'a LayerSpec, f32)> {
    let square = effects.iter().find(|e| e.params.contains_key("fc_corner_index"))?;
    let ParamValue::Text(link) = &square.params.get("fc_fill_link")?.value else { return None };
    let mut candidates = effects.iter().filter(|e| is_layer(e)).zip(specs).filter(|(e, _)| {
        e.params.contains_key("fc_cutout_band")
            && matches!(e.params.get("fc_fill_link").map(|v| &v.value), Some(ParamValue::Text(id)) if !id.is_empty() && id == link)
    });
    let (a, first) = candidates.next()?;
    let (b, second) = candidates.next()?;
    if candidates.next().is_some()
        || a.params.get("fc_glyph_pass")? != b.params.get("fc_glyph_pass")?
        || !a.params.get("opacity")?.is_animated()
        || first.transform.opacity != second.transform.opacity
    {
        return None;
    }
    let group = |e| super::super::nested_path(e, t).iter().map(|(_, alpha)| alpha).product::<f64>();
    let fade = group(a);
    (fade == group(b)).then_some((a, first, first.transform.opacity * fade as f32))
}

// The thickness of a horizontal strip survives text edits. Its width and
// wipe endpoints, on the other hand, belong to the original text block.
fn projected_strip(e: &EffectInstance, s: &LayerSpec, t: Tick) -> Option<([f64; 4], f64)> {
    use super::super::{layer_matrix, native_mask, xform};
    if s.transform.rotation != 0. {
        return None;
    }
    let ParamValue::Text(json) = &e.params.get("fc_native_mask")?.value else { return None };
    let masks = native_mask::group(json, t)?;
    let matrix = xform(&layer_matrix(s));
    let (l, y, r, b) = masks.first()?.path(&matrix).bounds()?;
    let (_, top, _, bottom) = masks.get(1)?.path(&matrix).bounds()?;
    let unit = f64::from(b - y);
    if !(unit > 0. && f64::from(r - l) > 2. * unit) {
        return None;
    }
    let half = f64::from((top + bottom - y - b).abs()) * 0.5;
    let cy = f64::from(y + b) * 0.5;
    let gutter = half - unit * 1.2;
    let fitted = [f64::from(l) + unit, cy - gutter, f64::from(r) - unit, cy + gutter];
    Some((fitted, unit))
}

// Only replace an estimated gutter when the linked crossing strips
// independently support it. Unrelated masks and large font changes
// keep the size-relative fallback.
pub(super) fn row_gap(effects: &[EffectInstance], specs: &[LayerSpec], t: Tick, estimate: f64) -> f64 {
    let Some((e, s, _)) = ornament_pass(effects, specs, t) else { return estimate };
    if matches!(plate_offset(e, t), Some(PlateMotion::Crossing(_)))
        && let Some((_, unit)) = projected_strip(e, s, t)
        && (unit - estimate).abs() <= estimate * 0.1
    {
        return unit;
    }
    estimate
}

fn carrier_geometry(e: &EffectInstance, s: &LayerSpec, t: Tick, ink: [f64; 4], side: f64) -> Option<([f64; 4], f64)> {
    let (fitted, unit) = projected_strip(e, s, t)?;
    let tolerance = side * 0.1;
    if (unit - side).abs() > tolerance || fitted.iter().zip(ink).any(|(a, b)| (a - b).abs() > tolerance) {
        return None;
    }
    Some((fitted, unit))
}

fn travel(width: f64, side: f64, motion: Option<PlateMotion>, border: f64, activity: f64) -> (f64, f64) {
    // Keep the opposite ends fixed to the live block. Widen only during
    // travel, tapering within one smear width of either parked position.
    if let Some(PlateMotion::Crossing(remaining)) = motion {
        let span = width + side;
        let extra = (side * 0.1).min(span * remaining.min(1. - remaining));
        return (extra, remaining * (span + extra) - extra);
    }
    // Keep the old bounded inset for unpaired tracks and the frame
    // visibility estimate for projects with no animated cutout.
    let inset =
        if let Some(PlateMotion::Inset(fraction)) = motion { fraction * width * ((fraction - 0.01) / 0.01).clamp(0., 1.) } else { side * border.clamp(0., 1.) };
    (side * 0.1 * activity, inset)
}

// A paired wipe has its own rim, independent of glyph substitutions.
// Where the square straddles an endpoint the cut follows the composition
// scale. Blend back to the title's scale as its trailing half clears the
// edge. Only the paint extent changes, never the trajectory.
fn ornament_profile(motion: Option<PlateMotion>, span: f64, side: f64, extra: f64, zoom: f64, separation: f64) -> (f32, f32) {
    if let Some(PlateMotion::Crossing(remaining)) = motion {
        let distance = span * remaining.min(1. - remaining);
        let contact = (1. - 2. * distance / side).clamp(0., 1.);
        let projected = if zoom > 0. { (extra / zoom).min(side * 0.5) } else { extra };
        let smear = extra + (projected - extra) * contact;
        ((side + smear) as f32, 0.05)
    } else {
        ((side + extra) as f32, 0.05 + 0.05 * separation.min(2.) as f32)
    }
}

// The wipe endpoints denote the last covered sample on the inner edge.
// A sample owns half a source pixel on either side. At the end of travel
// retain the part beyond the endpoint, tapering it out as the wipe leaves.
// The opposite edge stays fixed to the measured strip.
fn endpoint_coverage(motion: Option<PlateMotion>, span: f64, pitch: f64, index: u32) -> f64 {
    let Some(PlateMotion::Crossing(remaining)) = motion else { return 0. };
    let distance = span * remaining.min(1. - remaining);
    let extent = (pitch * 0.5 - distance).max(0.);
    if (index == 0) == (remaining < 0.5) { -extent } else { extent }
}

fn projected_pixel(effects: &[EffectInstance], canvas: (u32, u32), zoom: f64) -> f64 {
    let source = effects.iter().find_map(|e| {
        let ParamValue::Vec2(size) = e.params.get("fc_pass_canvas").or_else(|| e.params.get("fc_text_group_canvas"))?.value else { return None };
        ((1.0..=16384.).contains(&size.x) && (1.0..=16384.).contains(&size.y)).then_some(size)
    });
    source.map_or(0., |size| zoom * (f64::from(canvas.0) / size.x).min(f64::from(canvas.1) / size.y))
}

pub(super) fn place(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), specs: &mut [LayerSpec]) {
    let Some(toggle) = effects.iter().find_map(|e| e.params.get("fc_corner_preview")) else { return };
    let enabled = matches!(toggle.value_at(t), ParamValue::Bool(true));
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let mut height = 0_f64;
    let mut opacity = 0_f32;
    let mut fringe = [None; 2];
    let mut left_above = false;
    let spread = effects.iter().find_map(|e| e.params.get("fc_glitch_spread")).and_then(|v| v.value_at(t).as_f64()).filter(|v| v.is_finite());
    let mut separation = 0_f64;
    let mut activity = 0_f64;
    let mut edited = false;
    let layers = || effects.iter().filter(|e| is_layer(e));
    let pass = ornament_pass(effects, specs, t);
    let (pulse, motion) = if let Some((base, _, alpha)) = pass {
        (alpha, plate_offset(base, t))
    } else {
        let offset = layers().zip(specs.iter()).filter(|(_, s)| s.enabled && s.transform.opacity > 0.).find_map(|(e, _)| plate_offset(e, t));
        (1., offset)
    };
    // The checkbox controls the ornaments alone. Measure and refit the
    // frame even when the squares are hidden or their opacity is zero.
    for (e, s) in layers().zip(specs.iter()) {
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
                left_above = v.x > 0.;
                if !matches!(motion, Some(PlateMotion::Crossing(_)))
                    && let Some(registered) = super::registration(e, t, s, spread)
                {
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
            edited |= *original != text.text
                || ["font", "font_style", "size", "tracking", "caps"]
                    .iter()
                    .any(|key| e.params.get(&format!("fc_fitted_{key}")).is_some_and(|stored| e.params.get(*key) != Some(stored)));
        }
        let Some([l, top, r, b]) = super::super::text_ink_bounds(s) else { continue };
        bounds = [bounds[0].min(l), bounds[1].min(top), bounds[2].max(r), bounds[3].max(b)];
        height = height.max(b - top);
        opacity = opacity.max(s.transform.opacity);
        if !matches!(motion, Some(PlateMotion::Crossing(_)))
            && let Some(registered) = super::registration(e, t, s, Some(100.))
        {
            activity = activity.max(1. - registered);
        }
    }
    let mut border = 0_f64;
    let mut unit = side(bounds[2] - bounds[0], height);
    let mut corners = bounds;
    let mut original = None;
    if matches!(motion, Some(PlateMotion::Crossing(_))) && (1.0..=16384.).contains(&height) {
        if edited
            && let Some((e, s, _)) = pass
            && let Some((source, thickness)) = projected_strip(e, s, t)
            && (thickness - unit).abs() <= unit * 0.1
        {
            // Keep the authored vertical clearance and scale. Never
            // copy the original endpoints onto a resized text block.
            unit = thickness;
            original = Some(source);
        } else if edited {
            // Without a compatible strip, reserve two fitted gutters.
            corners[1] += unit * (0.7 - 2. / 3.);
            corners[3] -= unit * (0.7 - 2. / 3.);
        } else if let Some((e, s, _)) = pass
            && let Some(projected) = carrier_geometry(e, s, t, bounds, unit)
        {
            (corners, unit) = projected;
        }
    }
    if (1.0..=16384.).contains(&height) {
        for (e, s) in layers().zip(specs.iter_mut()) {
            if s.enabled
                && s.transform.opacity > 0.
                && e.params.contains_key("fc_text_group_decoration")
                && e.params.contains_key("fc_vector_outline")
                && !s.appearance.strokes.is_empty()
            {
                border = border.max(refit_frame(e, s, t, bounds, height, edited, original).unwrap_or_default());
            }
        }
    }
    let zoom = super::art_transform(effects, t).map_or(1., |(_, _, _, k)| k);
    let pitch = projected_pixel(effects, canvas, zoom).min(unit);
    for (e, s) in layers().zip(specs) {
        if let Some(color) = e.params.get("fc_band_color").and_then(|v| v.value_at(t).as_color()) {
            s.appearance.fill = Some(color);
            continue;
        }
        let Some(ParamValue::Choice(index @ 0..=1)) = e.params.get("fc_corner_index").map(|p| &p.value) else { continue };
        let LayerContent::Shape(shape) = &mut s.content else { continue };
        if !enabled || pulse <= 0. || !(1.0..=16384.).contains(&height) {
            s.enabled = false;
            continue;
        }
        // Keep the decoration proportional to the block on wide titles,
        // with a minimum and maximum relative to the row height.
        let (extra, inset) = travel(corners[2] - corners[0], unit, motion, border, activity);
        let (body, edge) = ornament_profile(motion, corners[2] - corners[0] + unit, unit, extra, zoom, separation);
        let contact = endpoint_coverage(motion, corners[2] - corners[0] + unit, pitch, *index);
        let extension = contact.abs() as f32;
        shape.size = (body + extension, unit as f32);
        s.transform.scale = Vec2::new(1., 1.);
        s.transform.opacity *= opacity;
        s.transform.position = center(corners, unit, extra, *index);
        s.transform.position.x += if *index == 0 { -inset } else { inset };
        s.transform.position.x += contact * 0.5;
        if let [Some(left), Some(right)] = fringe
            && let Some(fill) = s.appearance.fill
            && spread != Some(0.)
        {
            let nominal = body / (1. - 2. * edge);
            let width = nominal + extension;
            let rim = if extension > 0. { edge * nominal / width } else { edge };
            shape.size.0 = width;
            s.appearance.gradient = Some(split_ink(width, rim, [left, fill, right], pulse, left_above, extension));
        } else {
            s.transform.opacity *= pulse;
        }
    }
}

// The imported frame was measured against the original title. Preserve
// its animated local cutouts and refit the outline and matte together to
// the edited block. The two square ornaments delimit the outside edges.
fn refit_frame(e: &EffectInstance, s: &mut LayerSpec, t: Tick, bounds: [f64; 4], height: f64, edited: bool, original: Option<[f64; 4]>) -> Option<f64> {
    use super::super::{layer_matrix, native_mask, xform};
    if s.transform.rotation != 0. || s.appearance.fill.is_some_and(|c| c[3] > 0.) {
        return None;
    }
    let masks = native_mask::at(e, t, s)?;
    let first = masks.first().filter(|m| m.outline)?;
    let matrix = xform(&layer_matrix(s));
    let (l, y, r, b) = first.path(&matrix).bounds()?;
    let frame = [l, y, r, b].map(f64::from);
    let (a, k) = frame_fit(bounds, height, frame)?;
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
    let estimate = fit_stroked_bounds(k, f64::from(r - l), f64::from(b - y), pen);
    let k = original.and_then(|source| preserve_clearance(source, bounds, frame, estimate)).unwrap_or(estimate);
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

// The strip and outline share the original coordinate system. If they
// are concentric, an ink-size change should move each pair of opposite
// stroke centrelines by that same change. The measured margins already
// include the pen clearance, so do not subtract its width a second time.
fn preserve_clearance(source: [f64; 4], live: [f64; 4], frame: [f64; 4], estimate: Vec2) -> Option<Vec2> {
    let axis = |i: usize, fallback: f64| {
        let start = source[i] - frame[i];
        let end = frame[i + 2] - source[i + 2];
        let span = frame[i + 2] - frame[i];
        let target = live[i + 2] - live[i] + start + end;
        let margin = start.min(end);
        if margin <= 0. || (start - end).abs() > margin * 0.1 || (target - fallback * span).abs() > margin * 0.1 {
            return None;
        }
        let factor = target / span;
        (0.4..=2.5).contains(&factor).then_some(factor)
    };
    Some(Vec2::new(axis(0, estimate.x)?, axis(1, estimate.y)?))
}

#[test]
fn edited_outline_preserves_independent_authored_margins_and_rejects_unrelated_strips() {
    let source = [20., 25., 180., 95.];
    let live = [50., 20., 150., 100.];
    let frame = [0., 0., 200., 120.];
    let estimate = Vec2::new(0.7, 1.075);
    let scale = preserve_clearance(source, live, frame, estimate).unwrap();
    assert_eq!(scale, Vec2::new(140. / 200., 130. / 120.));
    assert!(preserve_clearance([10., 25., 170., 95.], live, frame, estimate).is_none());
    assert!(preserve_clearance([20., 5., 180., 115.], live, frame, estimate).is_none());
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

// Return unassociated colour for an encoded gradient stop. Compose
// before rasterizing so the same coverage is not applied three times.
fn over_ink(back: [f32; 4], front: [f32; 4]) -> [f32; 4] {
    let under = back[3] * (1. - front[3]);
    let alpha = front[3] + under;
    if alpha <= 0. {
        return [0.; 4];
    }
    let channel = |i: usize| (front[i] * front[3] + back[i] * under) / alpha;
    [channel(0), channel(1), channel(2), alpha]
}

// In measured multi-pass flashes the residual is neutral and grows as
// coverage drops. Approximate it by the squared ratio of uncovered to
// covered area in straight colour. Apply once to each finished overlap,
// keeping the animated alpha even where the resulting ink is black.
fn flash_ink(mut ink: [f32; 4]) -> [f32; 4] {
    let alpha = ink[3];
    let residual = if alpha <= 0.5 { 1. } else { ((1. - alpha) / alpha).powi(2) };
    for c in &mut ink[..3] {
        *c = (*c - residual).max(0.);
    }
    ink
}

// While a selector exposes only a single fading glyph, all three
// registered copies contribute to its coverage. Correct their combined
// colour as for a flashing ornament, without changing alpha or layout.
pub(super) fn fading_ink(effects: &[EffectInstance], specs: &mut [LayerSpec], t: Tick) {
    if !effects.iter().any(|e| e.params.contains_key("fc_corner_preview")) {
        return;
    }
    let mut rows = [Vec::new(), Vec::new()];
    for (i, e) in effects.iter().filter(|e| is_layer(e)).enumerate() {
        if let Some(ParamValue::Choice(row @ 0..=1)) = e.params.get("fc_fitted_row").map(|p| &p.value) {
            rows[*row as usize].push((i, e));
        }
    }
    for row in rows {
        if let [(a, ea), (b, eb), (c, ec)] = row.as_slice()
            && [ea, eb, ec].iter().filter(|e| e.params.contains_key("fc_pass_shift")).count() == 2
            && let Some(first) = fading_glyph(ea, &specs[*a], t)
            && let Some(second) = fading_glyph(eb, &specs[*b], t)
            && let Some(third) = fading_glyph(ec, &specs[*c], t)
            && first.0 == second.0
            && second.0 == third.0
        {
            let raw = over_ink(over_ink(first.1, second.1), third.1);
            let corrected = flash_ink(raw);
            for index in [*a, *b, *c] {
                if let Some(ink) = &mut specs[index].appearance.fill {
                    for k in 0..3 {
                        if raw[k] > 0. {
                            ink[k] *= corrected[k] / raw[k];
                        }
                    }
                }
            }
        }
    }
}

fn fading_glyph(e: &EffectInstance, s: &LayerSpec, t: Tick) -> Option<(usize, [f32; 4])> {
    let LayerContent::Text(src) = &s.content else { return None };
    if !s.enabled || !src.runs.is_empty() || s.appearance.fill?[3] != 1. || s.transform.opacity <= 0. {
        return None;
    }
    let frame = super::super::character_frame(e, t, s)?;
    let LayerContent::Text(text) = frame.content else { return None };
    if text.text != src.text || text.runs.len() != src.text.chars().count() {
        return None;
    }
    let mut glyph = None;
    for (range, style) in text.runs {
        let ink = style.fill?;
        if ink[3] >= 1. || (ink[3] > 0. && glyph.replace((range.start, ink)).is_some()) {
            return None;
        }
    }
    glyph
}

#[test]
fn selector_releases_the_ink_correction_as_soon_as_a_glyph_is_opaque() {
    use filmcraft_project::{Param, graphic};
    let sample = |end| {
        let mut e = graphic::new_text_layer("ZZ", Vec2::new(40., 80.), 30.);
        for (j, v) in [(0, 0.), (1, 0.), (2, end), (3, 0.), (4, 100.), (6, 0.)] {
            e.params.insert(format!("fc_char_0_{j}"), Param::new(ParamValue::Float(v)));
        }
        let mut s = graphic::eval_layer(&e, Tick::ZERO, (300, 160)).unwrap();
        s.appearance.fill = Some([0.8, 0.7, 0.9, 1.]);
        fading_glyph(&e, &s, Tick::ZERO)
    };
    assert_eq!(sample(75.).unwrap().1[3], 0.5);
    assert!(sample(25.).is_none());
    assert!(sample(100.).is_none());
}

fn split_ink(width: f32, edge: f32, [mut left, mut fill, mut right]: [[f32; 4]; 3], pulse: f32, left_above: bool, half_pixel: f32) -> LinearGradient {
    // The base covers both shifted copies at rest. During a blink
    // the rear colours show through in the original paint order.
    let stops = if pulse < 1. {
        for ink in [&mut left, &mut fill, &mut right] {
            ink[3] *= pulse;
        }
        // The thin exterior rim is softened. Its fully overlapping
        // interior contributes the original swatch before correction.
        let a = flash_ink(over_ink(left, fill));
        let b = flash_ink(over_ink(right, fill));
        let both = if left_above { over_ink(right, left) } else { over_ink(left, right) };
        let middle = flash_ink(over_ink(both, fill));
        soften_fringe(&mut left);
        soften_fringe(&mut right);
        left = flash_ink(left);
        right = flash_ink(right);
        let inner = 2. * edge;
        vec![
            (0., left),
            (edge, left),
            (edge, a),
            (inner, a),
            (inner, middle),
            (1. - inner, middle),
            (1. - inner, b),
            (1. - edge, b),
            (1. - edge, right),
            (1., right),
        ]
    } else {
        soften_fringe(&mut left);
        soften_fringe(&mut right);
        // Integrating a step across a pixel yields a linear transition.
        // Keep both constant regions even when the rim is subpixel.
        let radius = (half_pixel / width).min(edge).min(0.5 - edge);
        vec![(0., left), (edge - radius, left), (edge + radius, fill), (1. - edge - radius, fill), (1. - edge + radius, right), (1., right)]
    };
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
fn parked_endpoint_includes_the_inner_half_sample_at_each_canvas_scale() {
    use filmcraft_project::{Param, graphic};
    let mut layer = graphic::new_text_layer("A", Vec2::new(0., 0.), 48.);
    layer.params.insert("fc_pass_canvas".into(), Param::new(ParamValue::Vec2(Vec2::new(640., 360.))));
    let layers = [layer];
    let pitch = projected_pixel(&layers, (1600, 720), 0.75);
    assert_eq!(pitch, 1.5);
    let at = |r, i| endpoint_coverage(Some(PlateMotion::Crossing(r)), 100., pitch, i);
    assert_eq!(at(0., 0), -0.75);
    assert_eq!(at(1., 0), 0.75);
    assert_eq!(at(0., 1), 0.75);
    assert_eq!(at(0.005, 0), -0.25);
    assert_eq!(at(0.25, 0), 0.);
    assert_eq!(endpoint_coverage(None, 100., pitch, 0), 0.);
    assert_eq!(projected_pixel(&layers, (640, 360), 0.75), pitch * 0.5);
}

#[test]
fn inner_rim_is_integrated_without_altering_the_blink_or_opaque_centre() {
    let paints = [[1., 0., 0., 1.], [0.2, 0.3, 0.4, 1.], [0., 1., 1., 1.]];
    let ramp = |pulse, radius| split_ink(32., 0.125, paints, pulse, true, radius).vector.unwrap().stops;
    let stops = ramp(1., 0.5);
    assert_eq!((stops[2].0 - stops[1].0) * 32., 1.);
    assert_eq!(stops[2].1, paints[1]);
    assert_eq!(ramp(0.5, 0.5), ramp(0.5, 0.));
}

#[test]
fn estimated_rim_preserves_fill_and_alpha() {
    let fill = [0.4, 0.7, 0.1, 0.9];
    let ramp = split_ink(30., 0.05, [[1., 0., 0., 0.6], fill, [0., 1., 1., 0.7]], 1., false, 0.);
    let vector = ramp.vector.unwrap();
    assert_eq!(vector.stops[0].1, [0.5, 0., 0., 0.6]);
    assert_eq!(vector.stops[2].1, fill);
    assert_eq!(vector.stops[5].1, [0., 0.5, 0.5, 0.7]);
}

#[test]
fn carrier_projection_tracks_the_wipe_axis_only_when_the_strip_fits() {
    use filmcraft_project::{Param, graphic};
    let rect = |w: f32, cy: f32| [[-w, cy - 5.], [w, cy - 5.], [w, cy + 5.], [-w, cy + 5.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]);
    let mask = serde_json::json!([
        {"mode":"add","keys":[{"tick":0,"vertices":rect(70., 0.)}]},
        {"mode":"subtract","keys":[{"tick":0,"vertices":rect(80., 32.)}]}
    ]);
    let mut layer = graphic::new_shape_layer(0, Vec2::new(100., 80.), Vec2::new(140., 10.), vec![]);
    layer.params.insert("fc_native_mask".into(), Param::new(ParamValue::Text(mask.to_string())));
    let spec = graphic::eval_layer(&layer, Tick::ZERO, (200, 160)).unwrap();
    let projected = |ink| carrier_geometry(&layer, &spec, Tick::ZERO, ink, 9.8);
    let (bounds, size) = projected([40., 60.4, 160., 99.6]).unwrap();
    assert_eq!(center(bounds, size, 0., 1).y, 80. + 32.);
    assert!(projected([20., 60., 180., 100.]).is_none());
}

#[test]
fn linked_wipes_keep_the_row_gutter_independent_of_text_and_fade() {
    use filmcraft_project::{Param, graphic};
    let rect = |w: f32| [[-w, -6.], [w, -6.], [w, 6.], [-w, 6.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]);
    let plate = |widths: [f32; 5]| {
        let keys = widths.into_iter().zip([0, 5, 10, 15, 20]).map(|(w, tick)| serde_json::json!({"tick":tick,"vertices":rect(w)})).collect::<Vec<_>>();
        serde_json::json!({"mode":"subtract","keys":keys})
    };
    let mask = serde_json::json!([
        {"mode":"add","keys":[{"tick":0,"vertices":rect(120.)}]},
        // Both plates start at their nonzero base width. At the
        // handoff, one spans half its extent and the other half its base.
        plate([20., 40., 80., 40., 20.]), plate([20., 10., 20., 10., 20.])
    ]);
    let mut square = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(12., 12.), vec![]);
    square.params.insert("fc_fill_link".into(), Param::new(ParamValue::Text("accent".into())));
    let mut band = square.clone();
    square.params.insert("fc_corner_index".into(), Param::new(ParamValue::Choice(0)));
    for (key, value) in [
        ("fc_cutout_band", ParamValue::Bool(true)),
        ("fc_glyph_pass", ParamValue::Choice(3)),
        ("fc_rebased_strips", ParamValue::Bool(true)),
        ("fc_inner_subtractors", ParamValue::Choice(2)),
        ("fc_native_mask", ParamValue::Text(mask.to_string())),
    ] {
        band.params.insert(key.into(), Param::new(value));
    }
    let mut alpha = Param::new(ParamValue::Float(0.));
    alpha.put_keyframe(Tick::ZERO, ParamValue::Float(0.));
    alpha.put_keyframe(Tick(20), ParamValue::Float(100.));
    band.params.insert("opacity".into(), alpha);
    let effects = [band.clone(), band, square];
    assert!(matches!(plate_offset(&effects[0], Tick(5)), Some(PlateMotion::Crossing(0.5))));
    for t in [Tick::ZERO, Tick(5), Tick(10), Tick(15), Tick(20)] {
        let specs = effects.iter().map(|e| graphic::eval_layer(e, t, (640, 360)).unwrap()).collect::<Vec<_>>();
        assert_eq!(row_gap(&effects, &specs, t, 11.5), 12.);
        assert_eq!(row_gap(&effects, &specs, t, 18.), 18.);
        assert_eq!(row_gap(&effects[1..], &specs[1..], t, 11.5), 11.5);
    }
}

#[test]
fn crossing_blends_away_from_endpoints_and_ignores_unrelated_glyph_changes() {
    let profile = |phase, shift| ornament_profile(Some(PlateMotion::Crossing(phase)), 100., 10., 1., 0.5, shift);
    assert_eq!(profile(0.025, 0.), (11.5, 0.05));
    assert_eq!(profile(0.025, 0.), profile(0.975, 1.));
    assert_eq!(profile(0.5, 0.), (11., 0.05));
    assert_eq!(ornament_profile(Some(PlateMotion::Crossing(0.)), 100., 10., 0., 0.5, 0.).0, 10.);
    assert_eq!(ornament_profile(None, 100., 10., 1., 0.5, 1.), (11., 0.1));
    assert!(ornament_profile(Some(PlateMotion::Crossing(0.001)), 10., 1., 0.1, 0.001, 0.).0 <= 1.5);
}

#[test]
fn crossing_exchanges_sides_and_widens_only_in_transit() {
    let ink = [90., 100., 410., 160.];
    let pair = |remaining| {
        let (extra, inset) = travel(ink[2] - ink[0], 15., Some(PlateMotion::Crossing(remaining)), 1., 1.);
        (center(ink, 15., extra, 0).x - inset, center(ink, 15., extra, 1).x + inset, extra)
    };
    let (top, bottom, rest) = pair(0.);
    let (left, right, start) = pair(1.);
    let (a, b, moving) = pair(0.5);
    assert!(top > bottom && left < right);
    assert_eq!((left, right), (bottom, top));
    assert_eq!(a, b);
    assert!(moving > start && moving > rest);
}

#[test]
fn a_blink_stacks_only_where_the_displaced_inks_overlap() {
    let pulse = 0.4;
    let palette = [[1., 0., 0., 1.], [0., 1., 0., 1.], [0., 0., 1., 1.]];
    let ink = split_ink(20., 0.1, palette, pulse, true, 0.).vector.unwrap();
    let at = |x| super::super::stop_interval(&ink.alpha_stops, x).0;
    assert_eq!(at(0.05), &pulse);
    assert!(at(0.05) < at(0.15) && at(0.15) < at(0.5) && *at(0.5) < 1.);
    assert_eq!(at(0.85), at(0.15));
    let reversed = split_ink(20., 0.1, palette, pulse, false, 0.).vector.unwrap();
    let middle = |v: &VectorGradient| *super::super::stop_interval(&v.stops, 0.5).0;
    let [red, green, blue, alpha] = middle(&ink);
    assert!(green > red && red > blue && blue > 0.);
    assert_eq!(middle(&reversed), [blue, green, red, alpha]);
}

#[test]
fn partial_flash_removes_neutral_spill_after_compositing_without_changing_coverage() {
    let palette = [[0.9, 0.1, 0.2, 1.], [0.25, 0.2, 0.3, 1.], [0.1, 0.7, 0.6, 1.]];
    let middle = |pulse| {
        let ink = split_ink(24., 0.08, palette, pulse, true, 0.).vector.unwrap();
        *super::super::stop_interval(&ink.stops, 0.5).0
    };
    let dark = middle(0.2);
    assert!(dark[3] > 0. && dark[..3].iter().all(|&c| c == 0.));
    let pulse = 0.6;
    let [left, fill, right] = palette.map(|[r, g, b, a]| [r, g, b, a * pulse]);
    let raw = over_ink(over_ink(right, left), fill);
    let corrected = middle(pulse);
    assert_eq!(corrected[3], raw[3]);
    assert!(corrected[0] > 0. && corrected[0] < raw[0]);
    assert!(((corrected[0] - corrected[1]) - (raw[0] - raw[1])).abs() < 1e-6);
    assert_eq!(middle(1.), palette[1]);
}

#[test]
fn ornament_opacity_uses_its_own_pass_and_the_switch_leaves_the_fitted_frame_intact() {
    use filmcraft_project::{Param, graphic};
    let set = |e: &mut EffectInstance, key: &str, v| {
        e.params.insert(key.into(), Param::new(v));
    };
    let canvas = (640, 360);
    let mut text = graphic::new_text_layer("WIDE", Vec2::new(220., 170.), 48.);
    set(&mut text, "fc_text_instance", ParamValue::Text("row".into()));
    set(&mut text, "fc_fitted_source", ParamValue::Text("LONGER".into()));
    let [l, y, r, b] = super::super::text_ink_bounds(&graphic::eval_layer(&text, Tick::ZERO, canvas).unwrap()).unwrap();
    let mut frame = graphic::new_shape_layer(0, Vec2::new((l + r) * 0.5, (y + b) * 0.5), Vec2::new(r - l, b - y), vec![]);
    for key in ["fc_text_group_decoration", "fc_vector_outline", "stroke"] {
        set(&mut frame, key, ParamValue::Bool(true));
    }
    set(&mut frame, "fill", ParamValue::Bool(false));
    set(&mut frame, "stroke_width", ParamValue::Float(1.));
    let (w, h) = ((r - l) * 0.5, b - y);
    let vertices = [[-w, -h], [w, -h], [w, h], [-w, h]].map(|[x, y]| [x, y, 0., 0., 0., 0.]);
    let mask = serde_json::json!([{"mode":"add","keys":[{"tick":0,"vertices":vertices}]}]);
    set(&mut frame, "fc_native_mask", ParamValue::Text(mask.to_string()));
    let mut square = graphic::new_shape_layer(0, Vec2::new(0., 0.), Vec2::new(1., 1.), vec![]);
    set(&mut square, "fc_fill_link", ParamValue::Text("accent".into()));
    let mut carrier = square.clone();
    set(&mut carrier, "fc_cutout_band", ParamValue::Bool(true));
    set(&mut carrier, "fc_glyph_pass", ParamValue::Choice(3));
    let mut alpha = Param::new(ParamValue::Float(0.));
    alpha.put_keyframe(Tick::ZERO, ParamValue::Float(0.));
    alpha.put_keyframe(Tick(800), ParamValue::Float(100.));
    carrier.params.insert("opacity".into(), alpha);
    let mut displaced = carrier.clone();
    set(&mut displaced, "fc_fill_link", ParamValue::Text("rim".into()));
    set(&mut displaced, "opacity", ParamValue::Float(100.));
    set(&mut square, "fc_corner_index", ParamValue::Choice(0));
    let sample = |t, enabled| {
        let mut corner = square.clone();
        set(&mut corner, "fc_corner_preview", ParamValue::Bool(enabled));
        super::super::graphic_specs(&[displaced.clone(), carrier.clone(), carrier.clone(), frame.clone(), text.clone(), corner], t, canvas)
    };
    let hidden = sample(Tick::ZERO, true);
    let fading = sample(Tick(350), true);
    let visible = sample(Tick(800), true);
    let off = sample(Tick(800), false);
    assert!(!hidden[5].enabled && !off[5].enabled && visible[5].enabled);
    assert!(fading[5].transform.opacity > 0. && fading[5].transform.opacity < visible[5].transform.opacity);
    assert!(visible[3].transform.scale.x > 1.);
    assert_eq!(off[3].transform.scale, visible[3].transform.scale);
    assert_eq!(hidden[3].transform.scale, visible[3].transform.scale);
}
