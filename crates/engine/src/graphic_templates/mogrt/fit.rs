//! Calibrate a single editable title when older packages lack usable
//! transforms. Only measure high-contrast, flat-colour text. Never retain
//! poster pixels in the clip or use them as a playback frame.
use super::{GraphicsTemplate, Package, Tick};
use filmcraft_project::{Param, ParamValue as V, graphic};

struct Ink {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    color: [u8; 3],
    density: f64,
    profile: [f64; 24],
}
fn measure(w: u32, h: u32, rgba: &[u8]) -> Option<Ink> {
    if w < 32 || h < 16 || rgba.len() != w as usize * h as usize * 4 {
        return None;
    }
    let color = |p: &[u8]| -> [u8; 4] {
        let [r, g, b, a] = *p.first_chunk::<4>().unwrap_or(&[0; 4]);
        let pre = |v: u8| (u16::from(v) * u16::from(a) / 255) as u8;
        [pre(r), pre(g), pre(b), a]
    };
    let base = color(rgba);
    let diff = |p: [u8; 4], q: [u8; 4]| p.into_iter().zip(q).map(|(a, b)| a.abs_diff(b)).max().unwrap_or(0);
    let mut x0 = w;
    let mut x1 = 0;
    let mut y0 = h;
    let mut y1 = 0;
    let mut peak = 0;
    let mut ink = [0; 4];
    let mut rgb = [0; 3];
    for (n, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let x = n as u32 % w;
        let y = n as u32 / w;
        let v = color(p);
        let d = diff(v, base);
        if d < 32 {
            continue;
        }
        if x < 2 || y < 2 || x + 2 >= w || y + 2 >= h {
            return None;
        }
        x0 = x0.min(x);
        x1 = x1.max(x);
        y0 = y0.min(y);
        y1 = y1.max(y);
        if d > peak {
            peak = d;
            ink = v;
            rgb = *p.first_chunk()?;
        }
    }
    if peak < 96 || x1 < x0 + 10 || y1 < y0 + 5 {
        return None;
    }
    let width = x1 + 1 - x0;
    let height = y1 + 1 - y0;
    let mut profile = [0.; 24];
    let mut count = 0.;
    let mut other = 0.;
    for (n, p) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let v = color(p);
        if diff(v, base) < peak / 2 {
            continue;
        }
        count += 1.;
        if diff(v, ink) > 80 {
            other += 1.;
        }
        let x = n as u32 % w - x0;
        let y = n as u32 / w - y0;
        *profile.get_mut((x * 16 / width) as usize)? += 1.;
        *profile.get_mut(16 + (y * 8 / height) as usize)? += 1.;
    }
    let density = count / f64::from(width * height);
    if !(0.04..=0.65).contains(&density) || other > 0.4 * count {
        return None;
    }
    Some(Ink {
        x: f64::from(x0 + x1 + 1) / 2.,
        y: f64::from(y0 + y1 + 1) / 2.,
        w: f64::from(width),
        h: f64::from(height),
        color: rgb,
        density,
        profile: profile.map(|v| v / count),
    })
}

pub(super) fn fit(t: &mut GraphicsTemplate, package: &Package) -> Option<()> {
    let [layer] = t.layers.as_slice() else { return None };
    if layer.effect != graphic::TEXT_LAYER || package.author_app != "ppro" {
        return None;
    }
    let V::Text(text) = layer.params.get("text")?.value_at(Tick::ZERO) else { return None };
    if text.len() > 256 || text.lines().count() != 1 {
        return None;
    }
    let (w, h, p) = package.preview(800)?;
    let target = measure(w, h, &p)?;
    let [cw, ch] = t.canvas.map(f64::from);
    if (cw / ch - f64::from(w) / f64::from(h)).abs() > 0.02 {
        return None;
    }
    let mut candidate = t.clone();
    let render = |v: &GraphicsTemplate| {
        let (a, b, data) = super::super::thumbnail(v, w);
        measure(a, b, &data)
    };
    let reference = render(&candidate)?;
    if (target.w / target.h / (reference.w / reference.h) - 1.).abs() > 0.24
        || (target.density - reference.density).abs() > 0.16
        || target.profile.iter().zip(reference.profile).map(|(a, b)| (a - b).abs()).sum::<f64>() > 0.78
    {
        return None;
    }
    let ratio = target.w / reference.w;
    let l = candidate.layers.first_mut()?;
    let V::Float(size) = l.params.get("size")?.value_at(Tick::ZERO) else { return None };
    if !(0.15..=3.).contains(&ratio) || !(1.0..=2000.).contains(&(size * ratio)) {
        return None;
    }
    l.params.insert("size".into(), Param::new(V::Float(size * ratio)));
    let current = render(&candidate)?;
    let l = candidate.layers.first_mut()?;
    let V::Vec2(mut origin) = l.params.get("position")?.value_at(Tick::ZERO) else { return None };
    origin.x += (target.x - current.x) * cw / f64::from(w);
    origin.y += (target.y - current.y) * ch / f64::from(h);
    l.params.insert("position".into(), Param::new(V::Vec2(origin)));
    let [r, g, b] = target.color.map(|x| f32::from(x) / 255.);
    l.params.insert("fill_color".into(), Param::new(V::Color([r, g, b, 1.])));
    candidate.validate().ok()?;
    *t = candidate;
    Some(())
}

// Only for the static typography fallback, never authored motion or placement.
// Keep each recovered font size editable and fit the layers as one group.
pub(super) fn separate_titles(t: &mut GraphicsTemplate) -> Option<()> {
    use filmcraft_render::graphic_clip::{graphic_specs, layer_bounds};
    let [w, h] = t.canvas;
    if !(2..=24).contains(&t.layers.len()) || w == 0 || h == 0 {
        return None;
    }
    let specs = graphic_specs(&t.layers, Tick::ZERO, (w, h));
    let boxes = specs.iter().map(layer_bounds).collect::<Vec<_>>();
    if boxes.len() != t.layers.len() || !boxes.windows(2).any(|pair| pair[0][3] > pair[1][1]) {
        return None;
    }
    let width = f64::from(w);
    let height = f64::from(h);
    let row = height / boxes.len() as f64;
    let mut fit = 1f64;
    for [x, y, r, b] in &boxes {
        if ![x, y, r, b].into_iter().all(|v| v.is_finite()) || r <= x || b <= y {
            return None;
        }
        fit = fit.min(width * 0.9 / (r - x)).min(row * 0.80 / (b - y));
    }
    if fit < 0.01 {
        return None;
    }
    let mut next = t.clone();
    for (i, ((layer, spec), [x, y, r, b])) in next.layers.iter_mut().zip(specs).zip(boxes).enumerate() {
        let mut pos = spec.transform.position;
        pos.x = width * 0.5 + (pos.x - (x + r) * 0.5) * fit;
        pos.y = row * (i as f64 + 0.5) + (pos.y - (y + b) * 0.5) * fit;
        layer.params.insert("position".into(), Param::new(V::Vec2(pos)));
        layer.params.insert("scale".into(), Param::new(V::Float(100. * fit)));
    }
    next.validate().ok()?;
    *t = next;
    Some(())
}

// Width-ratio expressions are not necessarily equality constraints. This
// fallback is restricted to two colliding groups, one of which depends on
// the width of another text layer. Use the other group's visible width,
// and keep each instance's offset relative to its own group's center.
fn fit_sibling_width(t: &GraphicsTemplate, groups: &[usize]) -> Option<GraphicsTemplate> {
    use filmcraft_render::graphic_clip::{graphic_specs, text_ink_bounds};
    let [w, h] = t.canvas;
    let specs = graphic_specs(&t.layers, Tick::ZERO, (w, h));
    let mut ink = [[f64::MAX, f64::MAX, f64::MIN, f64::MIN]; 2];
    let mut depends = [false; 2];
    for ((layer, spec), &i) in t.layers.iter().zip(&specs).zip(groups) {
        if !layer.params.contains_key("fc_estimated_group_matte")
            || ["rotation", "scale", "scale_width"].iter().any(|k| layer.params.get(*k).is_some_and(Param::is_animated))
        {
            return None;
        }
        depends[i] |= layer.params.contains_key("fc_sibling_width_hint");
        let [x, y, r, b] = text_ink_bounds(spec)?;
        let v = &mut ink[i];
        *v = [v[0].min(x), v[1].min(y), v[2].max(r), v[3].max(b)];
    }
    let width = |i: usize| ink[i][2] - ink[i][0];
    let child = match depends {
        [true, false] => 0,
        [false, true] => 1,
        // Shared unresolved ancestors can tag both lines. Avoid enlarging
        // either line beyond its native width.
        [true, true] => usize::from(width(1) > width(0)),
        _ => return None,
    };
    let ratio = width(1 - child) / width(child);
    if !(0.5..=2.).contains(&ratio) {
        return None;
    }
    let mut scales = [1., 1.];
    scales[child] = ratio;
    let heights: [f64; 2] = std::array::from_fn(|i| (ink[i][3] - ink[i][1]) * scales[i]);
    let gap = heights[0].min(heights[1]) * 0.5;
    if heights[0] + heights[1] + gap > f64::from(h) * 0.94 || width(1 - child) > f64::from(w) {
        return None;
    }
    let mid = f64::from(h) * 0.5;
    let centers = [mid - (heights[1] + gap) * 0.5, mid + (heights[0] + gap) * 0.5];
    let mut next = t.clone();
    for (layer, &i) in next.layers.iter_mut().zip(groups) {
        let factor = scales[i];
        if i == child {
            for key in ["scale", "scale_width"] {
                if let Some(scale) = layer.params.get_mut(key) {
                    scale.map_values(|v| match v {
                        V::Float(a) => V::Float(a * factor),
                        other => other,
                    });
                }
            }
        }
        let [x, y, r, b] = ink[i];
        layer.params.get_mut("position")?.map_values(|v| match v {
            V::Vec2(mut pos) => {
                pos.x = f64::from(w) * 0.5 + (pos.x - (x + r) * 0.5) * factor;
                pos.y = centers[i] + (pos.y - (y + b) * 0.5) * factor;
                V::Vec2(pos)
            }
            other => other,
        });
        // Width dependence belongs to the fitted rows. A missing group
        // zoom must not switch off either the gutter or edit-time reflow.
        if i == child {
            layer.params.insert("fc_width_follower".into(), Param::new(V::Bool(true)));
        }
        layer.params.insert("fc_fitted_width".into(), Param::new(V::Bool(true)));
        layer.params.insert("fc_fitted_row".into(), Param::new(V::Choice(i as u32)));
        layer.params.insert("fc_fitted_source".into(), layer.params.get("text")?.clone());
        // Keep the imported metrics for comparing the live glyph layout.
        for key in ["font", "font_style", "size", "tracking", "caps"] {
            if let Some(p) = layer.params.get(key).cloned() {
                layer.params.insert(format!("fc_fitted_{key}"), p);
            }
        }
    }
    // When duplicate text is split into color passes, its missing
    // parent formula can leave the copies displaced even after the
    // character transition settles. Identify shared secondary paints
    // across rows without consulting their colors, labels or names.
    if let Some(passes) = color_passes(&next, groups) {
        let canvas = filmcraft_geom::Vec2::new(f64::from(w), f64::from(h));
        for (i, shift) in passes {
            next.layers[i].params.insert("fc_pass_shift".into(), Param::new(V::Vec2(shift)));
            next.layers[i].params.insert("fc_pass_canvas".into(), Param::new(V::Vec2(canvas)));
        }
    }
    next.validate().ok()?;
    Some(next)
}

fn color_passes(t: &GraphicsTemplate, groups: &[usize]) -> Option<Vec<(usize, filmcraft_geom::Vec2)>> {
    use filmcraft_geom::Vec2;
    use filmcraft_render::graphic_clip::{graphic_specs, text_ink_bounds};
    let [width, height] = t.canvas;
    if width == 0 || height == 0 || t.layers.len() != groups.len() || groups.iter().any(|&i| i > 1) {
        return None;
    }
    let specs = graphic_specs(&t.layers, Tick::ZERO, (width, height));
    if specs.len() != groups.len() {
        return None;
    }
    let mut paints = std::collections::BTreeMap::new();
    let mut points = Vec::new();
    let mut main = [None; 2];
    for ((e, &row), spec) in t.layers.iter().zip(groups).zip(&specs) {
        let V::Text(link) = &e.params.get("fc_fill_link")?.value else { return None };
        if link.is_empty() || !e.params.contains_key("fc_char_0_0") {
            return None;
        }
        // Layer anchors can differ even for identical text. Align ink
        // after fitting, in the same coordinates as the native renderer.
        let [left, top, right, bottom] = text_ink_bounds(spec)?;
        let pos = Vec2::new((left + right) * 0.5, (top + bottom) * 0.5);
        *paints.entry(link).or_insert(0u32) |= 1 << row;
        points.push((row, link, pos));
    }
    if paints.values().filter(|&&bits| bits == 3).count() != 2 {
        return None;
    }
    for &(row, id, pos) in &points {
        if paints[id] != 3 && main[row].replace(pos).is_some() {
            return None;
        }
    }
    let mut passes = vec![];
    for (i, (row, id, pos)) in points.into_iter().enumerate() {
        if paints[id] != 3 {
            continue;
        }
        let delta = main[row]? - pos;
        let d = delta.x.hypot(delta.y);
        if !(0.0..=f64::from(t.canvas[0]) * 0.025).contains(&d) {
            return None;
        }
        if d > 0. || t.layers.iter().any(|e| e.params.contains_key("fc_chromatic")) {
            // Keep the full registration offset, including fractions
            // of a pixel. Any residual fringe scales up in UHD.
            passes.push((i, Vec2::new(delta.x / f64::from(width), delta.y / f64::from(width))));
        }
    }
    Some(passes)
}

/// An omitted expression can collapse two different published titles onto
/// the same baseline. Offset whole groups, keeping authored differences
/// within the group and leaving animated placement alone.
pub(super) fn separate_instances(t: &mut GraphicsTemplate) -> Option<()> {
    use filmcraft_project::gtemplate::{ControlKind, layer_uid};
    use filmcraft_render::graphic_clip::{graphic_specs, layer_bounds};
    if t.layers.iter().any(|l| l.effect != graphic::TEXT_LAYER) {
        let mut text = t.clone();
        text.layers.retain(|l| l.effect == graphic::TEXT_LAYER);
        // Shape controls would point to absent layers in this temporary
        // layout view. Leave the original bindings on the full template.
        text.controls.retain(|c| text.layers.iter().any(|l| layer_uid(l) == c.layer));
        text.validate().ok()?;
        separate_instances(&mut text)?;
        for (layer, adjusted) in t.layers.iter_mut().filter(|l| l.effect == graphic::TEXT_LAYER).zip(text.layers) {
            *layer = adjusted;
        }
        return Some(());
    }
    let [w, h] = t.canvas;
    if w == 0 || h == 0 || !(2..=64).contains(&t.layers.len()) {
        return None;
    }
    let group = |e: &filmcraft_project::EffectInstance| match &e.params.get("fc_text_instance")?.value {
        V::Text(s) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let mut order = Vec::new();
    for c in t.controls.iter().filter(|c| c.kind == ControlKind::Text) {
        let id = group(t.layers.iter().find(|l| layer_uid(l) == c.layer)?)?;
        if order.contains(&id) {
            return None;
        }
        order.push(id);
    }
    if !(2..=24).contains(&order.len()) {
        return None;
    }
    let specs = graphic_specs(&t.layers, Tick::ZERO, (w, h));
    if specs.len() != t.layers.len() {
        return None;
    }
    let mut boxes = vec![[f64::MAX, f64::MAX, f64::MIN, f64::MIN]; order.len()];
    let mut groups = Vec::new();
    for (e, s) in t.layers.iter().zip(&specs) {
        // The estimated plates are in layer coordinates. Moving the whole
        // instance translates them with the text and preserves their keys.
        let fixed_mask = e.params.contains_key("fc_native_mask") && !matches!(e.params.get("fc_estimated_group_matte").map(|p| &p.value), Some(V::Bool(true)));
        if e.effect != graphic::TEXT_LAYER || fixed_mask {
            return None;
        }
        let pos = e.params.get("position")?;
        let V::Vec2(start) = pos.value_at(Tick::ZERO) else { return None };
        if pos.keyframes.iter().any(|k| !matches!(k.value,V::Vec2(p) if (p.x-start.x).abs()<0.01&&(p.y-start.y).abs()<0.01)) {
            return None;
        }
        let id = group(e)?;
        let i = order.iter().position(|s| *s == id)?;
        groups.push(i);
        let [x, y, r, b] = layer_bounds(s);
        let bb = &mut boxes[i];
        *bb = [bb[0].min(x), bb[1].min(y), bb[2].max(r), bb[3].max(b)];
    }
    if boxes.iter().any(|v| v.iter().any(|x| !x.is_finite()) || v[0] >= v[2] || v[1] >= v[3]) {
        return None;
    }
    let collision = boxes.iter().enumerate().any(|(i, a)| {
        boxes[..i].iter().any(|b| {
            let overlap = |k: usize| a[k + 2].min(b[k + 2]) - a[k].max(b[k]) > 0.6 * (a[k + 2] - a[k]).min(b[k + 2] - b[k]);
            overlap(0) && overlap(1)
        })
    });
    if !collision {
        return None;
    }
    if order.len() == 2
        && let Some(next) = fit_sibling_width(t, &groups)
    {
        *t = next;
        return Some(());
    }
    let gap = f64::from(h) * 0.025;
    let height = boxes.iter().map(|v| v[3] - v[1]).sum::<f64>() + gap * (order.len() - 1) as f64;
    if height > f64::from(h) * 0.94 {
        return None;
    }
    let mut top = (f64::from(h) - height) * 0.5;
    let shifts = boxes
        .iter()
        .map(|v| {
            let dy = top - v[1];
            top += v[3] - v[1] + gap;
            dy
        })
        .collect::<Vec<_>>();
    let mut next = t.clone();
    for (l, i) in next.layers.iter_mut().zip(groups) {
        l.params.get_mut("position")?.map_values(|v| match v {
            V::Vec2(mut p) => {
                p.y += shifts[i];
                V::Vec2(p)
            }
            other => other,
        });
    }
    next.validate().ok()?;
    *t = next;
    Some(())
}

// Readability fallback for two repeated title groups with estimated mattes.
// A single, fully visible representative per group must stay in the frame
// while its other instances remain clipped. Do not move verified layouts.
type ProjectedRow = ([f64; 4], usize);
fn displaced_rows(t: &GraphicsTemplate) -> Option<[ProjectedRow; 2]> {
    use filmcraft_render::graphic_clip::{graphic_specs, text_ink_bounds};
    let [w, h] = t.canvas;
    let (cw, ch) = (f64::from(w), f64::from(h));
    let mut groups = std::collections::BTreeMap::new();
    for (i, layer) in t.layers.iter().enumerate().filter(|(_, l)| l.effect == graphic::TEXT_LAYER) {
        let V::Text(key) = &layer.params.get("fc_text_instance")?.value else { return None };
        if key.is_empty()
            || !layer.params.get("position")?.is_animated()
            || !layer.params.contains_key("fc_native_mask")
            || !matches!(layer.params.get("fc_fit_text_matte")?.value, V::Bool(true))
        {
            return None;
        }
        groups.entry(key).or_insert_with(Vec::new).push(i);
    }
    if groups.len() != 2 || groups.values().any(|g| g.len() < 2) {
        return None;
    }
    let mut rows = Vec::new();
    let snapshots = [7, 8, 9].map(|n| graphic_specs(&t.layers, Tick(t.duration.0 / 16 * n), (w, h)));
    for indices in groups.into_values() {
        let mut chosen = None;
        for (j, specs) in snapshots.iter().enumerate() {
            let mut visible = None;
            for &i in &indices {
                let s = specs.get(i)?;
                let bounds @ [x, y, r, b] = text_ink_bounds(s)?;
                if s.enabled && s.transform.opacity > 0. && x >= 0. && y >= 0. && r <= cw && b <= ch {
                    if visible.replace(i).is_some() {
                        return None;
                    }
                    if j == 1 {
                        rows.push((bounds, i));
                    }
                }
            }
            let i = visible?;
            if chosen.replace(i).is_some_and(|prev| prev != i) {
                return None;
            }
        }
    }
    rows.sort_by(|a, b| (a.0[3] - a.0[1]).total_cmp(&(b.0[3] - b.0[1])));
    rows.try_into().ok()
}

// A design switch can leave one sibling of each row outside the canvas.
// Measure each branch independently. Require exactly two text groups and
// mutually exclusive instances before correcting an offscreen position.
fn switched_rows(t: &mut GraphicsTemplate) -> Option<()> {
    use filmcraft_geom::Vec2;
    use filmcraft_project::gtemplate::{ControlKind, TemplateControl, layer_uid};
    use filmcraft_render::graphic_clip::{graphic_specs, text_ink_bounds};
    let mut carriers = t.controls.iter().filter(|c| c.param.starts_with("fc_switch_"));
    let switch = carriers.next()?;
    if carriers.next().is_some() {
        return None;
    }
    let mut groups = std::collections::BTreeMap::new();
    let required = format!("fc_requires_{}", switch.id);
    for (i, l) in t.layers.iter().enumerate().filter(|(_, l)| l.effect == graphic::TEXT_LAYER) {
        let V::Text(id) = &l.params.get("fc_text_instance")?.value else { return None };
        let V::Bool(on) = l.params.get(&required)?.value else { return None };
        if !l.params.contains_key("fc_native_mask") || id.is_empty() {
            return None;
        }
        let pair = groups.entry(id).or_insert([None; 2]);
        if pair[usize::from(on)].replace(i).is_some() {
            return None;
        }
    }
    if groups.len() != 2 {
        return None;
    }
    // When exactly one instance of each row lies inside the canvas
    // through the settled interval, reuse those intact text mattes in
    // either design. Keep the visibility gates on the artwork.
    let mut shared = t.clone();
    for layer in shared.layers.iter_mut().filter(|l| l.effect == graphic::TEXT_LAYER) {
        layer.params.remove(&required);
    }
    if let Some(rows) = displaced_rows(&shared) {
        apply_displaced_rows(&mut shared, rows)?;
        *t = shared;
        return Some(());
    }
    let mut next = t.clone();
    let [width, height] = t.canvas;
    let (w, h) = (f64::from(width), f64::from(height));
    let specs = graphic_specs(&t.layers, Tick(t.duration.0 / 2), (width, height));
    let mut carrier = None;
    for branch in 0..2 {
        let mut rows = Vec::new();
        for indices in groups.values() {
            let i = indices[branch]?;
            let bounds = text_ink_bounds(specs.get(i)?)?;
            rows.push((bounds, i));
        }
        rows.sort_by(|a, b| (a.0[3] - a.0[1]).total_cmp(&(b.0[3] - b.0[1])));
        let [(a, _), (b, _)] = rows[..] else { return None };
        let (small, large) = (a[3] - a[1], b[3] - b[1]);
        if small >= large * 0.85 || small + large > h * 2. || a[2] >= b[0] && b[2] >= a[0] && a[3] <= b[1] {
            return None;
        }
        let widest = (a[2] - a[0]).max(b[2] - b[0]);
        let scale = (w * 0.85 / widest).min(h * 0.6 / (small + large)).min(1.);
        let mut y = (h - scale * (small + large) - h * 0.025) * 0.5;
        for ([x, top, r, bot], i) in rows {
            let center = Vec2::new((x + r) * 0.5, (top + bot) * 0.5);
            let target = Vec2::new(w * 0.5, y + scale * (bot - top) * 0.5);
            let params = &mut next.layers[i].params;
            let source = params.get("text")?.clone();
            params.insert("fc_row_source".into(), source);
            params.insert("fc_row_room".into(), Param::new(V::Float(widest / (r - x))));
            params.insert("fc_row_shift".into(), Param::new(V::Vec2(target - center)));
            params.insert("fc_row_fit".into(), Param::new(V::Float(scale)));
            carrier.get_or_insert(i);
            y += scale * (bot - top) + h * 0.025;
        }
    }
    let layer = &mut next.layers[carrier?];
    layer.params.insert("fc_center_rows".into(), Param::new(V::Bool(true)));
    layer.params.insert("fc_rows_canvas".into(), Param::new(V::Vec2(Vec2::new(w, h))));
    next.controls.push(TemplateControl {
        id: "filmcraft.centerRows".into(),
        name: "Center title rows".into(),
        kind: ControlKind::Checkbox,
        layer: layer_uid(layer),
        param: "fc_center_rows".into(),
        ..Default::default()
    });
    next.validate().ok()?;
    *t = next;
    Some(())
}

pub(super) fn projected_rows(t: &mut GraphicsTemplate) -> Option<()> {
    if t.duration.0 < 16
        // Count typography separately. Additional background artwork
        // should not disable a previously valid two-row correction.
        || t.layers.len() > 64
        || t.layers.iter().filter(|layer| layer.effect == graphic::TEXT_LAYER).count() > 32
        || !t.layers.iter().any(|l| l.params.contains_key("fc_width_curve"))
        || t.layers.iter().any(|l| l.params.contains_key("fc_center_rows"))
    {
        return None;
    }
    if switched_rows(t).is_some() {
        return Some(());
    }
    let rows = displaced_rows(t)?;
    apply_displaced_rows(t, rows)
}
fn apply_displaced_rows(t: &mut GraphicsTemplate, rows: [ProjectedRow; 2]) -> Option<()> {
    use filmcraft_geom::Vec2;
    use filmcraft_project::gtemplate::{ControlKind, TemplateControl, layer_uid};
    let [w, h] = t.canvas.map(f64::from);
    let [(small, _), (large, _)] = rows;
    let heights = [small[3] - small[1], large[3] - large[1]];
    let side_gap = (small[0] - large[2]).max(large[0] - small[2]);
    let center = (large[0] + large[2]) * 0.5;
    // Require one central heading and one substantially smaller, detached
    // line in the outer quarter. Preserve normal adjacent rows and columns.
    if heights[0] >= heights[1] * 0.75 || side_gap <= 0. || (center - w * 0.5).abs() > w * 0.25 || ((small[0] + small[2]) * 0.5 - w * 0.5).abs() <= w * 0.25 {
        return None;
    }
    let height = heights[0] + heights[1] + h * 0.025;
    if height > h * 0.9 {
        return None;
    }
    let mut next = t.clone();
    let mut top = (h - height) * 0.5;
    // Correct only the two measured instances. Translating a clipped
    // sibling by the same delta could expose it inside the frame.
    for ([x, y, r, b], i) in rows {
        let delta = Vec2::new((w - x - r) * 0.5, top - y);
        top += b - y + h * 0.025;
        let params = &mut next.layers[i].params;
        let source = params.get("text")?.clone();
        params.insert("fc_row_source".into(), source);
        // Both rows share the space occupied by the wider original row.
        // The ratio preserves relative widths through animated scale.
        params.insert("fc_row_room".into(), Param::new(V::Float(((large[2] - large[0]).max(small[2] - small[0])) / (r - x))));
        params.insert("fc_row_shift".into(), Param::new(V::Vec2(delta)));
    }
    let carrier = &mut next.layers[rows[0].1];
    carrier.params.insert("fc_center_rows".into(), Param::new(V::Bool(true)));
    carrier.params.insert("fc_rows_canvas".into(), Param::new(V::Vec2(Vec2::new(w, h))));
    next.controls.push(TemplateControl {
        id: "filmcraft.centerRows".into(),
        name: "Center title rows".into(),
        kind: ControlKind::Checkbox,
        layer: layer_uid(carrier),
        param: "fc_center_rows".into(),
        min: None,
        max: None,
    });
    next.validate().ok()?;
    *t = next;
    Some(())
}

// A lost matte can expose the edge of an otherwise hidden duplicate.
// Only omit a persistently clipped copy when its sibling remains entirely
// in frame at every sampled point in the central half of the timeline.
pub(super) fn clipped_copies(t: &mut GraphicsTemplate) -> Option<()> {
    use filmcraft_project::gtemplate::layer_uid;
    use filmcraft_render::graphic_clip::{graphic_specs, layer_bounds};
    let [w, h] = t.canvas;
    if !(2..=32).contains(&t.layers.len()) || w == 0 || h == 0 || t.duration.0 <= 0 {
        return None;
    }
    let mut groups = std::collections::BTreeMap::<String, Vec<usize>>::new();
    for (i, l) in t.layers.iter().enumerate() {
        if let Some(V::Text(s)) = l.params.get("fc_text_instance").map(|p| &p.value)
            && !s.is_empty()
            && l.effect == graphic::TEXT_LAYER
        {
            groups.entry(s.clone()).or_default().push(i);
        }
    }
    let mut replace = std::collections::BTreeMap::new();
    for pair in groups.values() {
        let [a, b] = pair.as_slice() else { continue };
        let coverage = |i: usize| -> Option<usize> {
            let layer = &t.layers[i];
            if !layer.params.get("position")?.is_animated() || layer.params.contains_key("fc_native_mask") {
                return None;
            }
            let mut count = 0;
            for k in 2..=6 {
                let specs = graphic_specs(std::slice::from_ref(layer), Tick((t.duration.0 / 8) * k), (w, h));
                let spec = specs.first()?;
                let [x, y, r, b] = layer_bounds(spec);
                if spec.transform.opacity <= 0. || ![x, y, r, b].iter().all(|v| v.is_finite()) || x >= r || y >= b {
                    return None;
                }
                count += usize::from(x >= 0. && y >= 0. && r <= f64::from(w) && b <= f64::from(h));
            }
            Some(count)
        };
        let (lost, keep) = match (coverage(*a), coverage(*b)) {
            (Some(0), Some(5)) => (*a, *b),
            (Some(5), Some(0)) => (*b, *a),
            _ => continue,
        };
        if t.layers[lost].params.contains_key("fc_matte_lost") {
            replace.insert(layer_uid(&t.layers[lost]), layer_uid(&t.layers[keep]));
        }
    }
    if replace.is_empty() {
        return None;
    }
    let mut next = t.clone();
    next.layers.retain(|l| !replace.contains_key(&layer_uid(l)));
    // The verified composition/layer UID belongs to the published field.
    // Keep that identity even when its first projected copy is omitted.
    for (lost, keep) in replace {
        if t.controls.iter().any(|c| c.layer == lost) {
            if t.controls.iter().any(|c| c.layer == keep) {
                return None;
            }
            let survivor = next.layers.iter_mut().find(|l| layer_uid(l) == keep)?;
            survivor.layer.as_mut()?.uid = lost;
        }
    }
    next.validate().ok()?;
    *t = next;
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_secondary_fills_require_close_animated_copies() {
        use filmcraft_geom::Vec2;
        let mut t = GraphicsTemplate { canvas: [1000, 500], ..Default::default() };
        for (i, id) in ["left", "main1", "right", "left", "main2", "right"].into_iter().enumerate() {
            let mut e = graphic::new_text_layer("Ink", Vec2::new(500. + (if i < 3 { 4. } else { 0.75 }) * ((i % 3) as f64 - 1.), 250.), 40.);
            e.params.insert("fc_char_0_0".into(), Param::new(V::Float(0.)));
            e.params.insert("fc_fill_link".into(), Param::new(V::Text(id.into())));
            t.layers.push(e);
        }
        let groups = [0, 0, 0, 1, 1, 1];
        let shifts = color_passes(&t, &groups).unwrap();
        assert_eq!(shifts.len(), 4);
        assert!((shifts[0].1.x - 0.004).abs() < 1e-7);
        assert!((shifts[1].1.x + 0.004).abs() < 1e-7);
        assert!((shifts[2].1.x - 0.00075).abs() < 1e-7);
        t.layers[0].params.insert("position".into(), Param::new(V::Vec2(Vec2::new(200., 250.))));
        assert!(color_passes(&t, &groups).is_none());
        t.layers[0].params.remove("fc_char_0_0");
        assert!(color_passes(&t, &groups).is_none());
    }
    #[test]
    fn estimated_centering_is_reversible_and_scales_with_the_canvas() {
        use filmcraft_geom::Vec2;
        use filmcraft_render::graphic_clip::{graphic_specs, text_ink_bounds};
        let Some(bytes) = crate::graphic_templates::tests::local_template("01-lower-third.mogrt") else { return };
        let source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
        let mut t = super::super::mapping::titles(&source, "sample", Tick(800), [800, 400]).unwrap().0.template;
        t.layers = vec![t.layers[0].clone(); 4];
        filmcraft_project::gtemplate::ensure_uids(&mut t.layers);
        for (i, l) in t.layers.iter_mut().enumerate() {
            let main = i % 2 == 0;
            let x = if i >= 2 {
                1200.
            } else if main {
                400.
            } else {
                700.
            };
            for (key, value) in [
                ("text", V::Text("Ink".into())),
                ("align", V::Choice(1)),
                ("size", V::Float(if main { 64. } else { 24. })),
                ("fc_native_mask", V::Text("[]".into())),
                ("fc_text_instance", V::Text((i % 2).to_string())),
                ("fc_fit_text_matte", V::Bool(true)),
                ("fc_width_curve", V::Text(serde_json::to_string(&[1.; 17]).unwrap())),
            ] {
                l.params.insert(key.into(), Param::new(value));
            }
            let pos = l.params.get_mut("position").unwrap();
            pos.put_keyframe(Tick(0), V::Vec2(Vec2::new(x - 10., 250.)));
            pos.put_keyframe(Tick(800), V::Vec2(Vec2::new(x + 10., 250.)));
        }
        let mut variants = t.clone();
        for (i, l) in variants.layers.iter_mut().enumerate() {
            l.params.insert("fc_requires_mode".into(), Param::new(V::Bool(i < 2)));
        }
        variants.layers[0].params.insert("fc_switch_mode".into(), Param::new(V::Bool(true)));
        variants.controls.push(filmcraft_project::gtemplate::TemplateControl {
            id: "mode".into(),
            name: "Design".into(),
            layer: filmcraft_project::gtemplate::layer_uid(&variants.layers[0]),
            param: "fc_switch_mode".into(),
            kind: filmcraft_project::gtemplate::ControlKind::Checkbox,
            ..Default::default()
        });
        assert!(projected_rows(&mut variants).is_some());
        assert_eq!(variants.layers.iter().filter(|l| l.params.contains_key("fc_row_shift")).count(), 2);
        for value in [true, false] {
            variants.layers[0].params.insert("fc_switch_mode".into(), Param::new(V::Bool(value)));
            let specs = graphic_specs(&variants.layers, Tick(400), (800, 400));
            assert_eq!(specs.iter().filter(|s| s.enabled).count(), 4);
            for spec in specs.iter().take(2) {
                let [x, _, r, _] = filmcraft_render::graphic_clip::text_ink_bounds(spec).unwrap();
                assert!(((x + r) * 0.5 - 400.).abs() < 0.1);
            }
        }
        let mut decorated = t.clone();
        for _ in 0..32 {
            decorated.layers.push(graphic::new_shape_layer(0, Vec2::new(400., 200.), Vec2::new(80., 80.), vec![]));
        }
        filmcraft_project::gtemplate::ensure_uids(&mut decorated.layers);
        assert!(projected_rows(&mut decorated).is_some());
        let before = graphic_specs(&t.layers, Tick(400), (800, 400));
        let mut fixed = t.clone();
        fixed.layers[1].params.remove("fc_fit_text_matte");
        assert!(projected_rows(&mut fixed).is_none());
        projected_rows(&mut t).unwrap();
        assert!(t.layers[2..].iter().all(|l| !l.params.contains_key("fc_row_shift")));
        assert!(projected_rows(&mut t).is_none());
        for (w, h) in [(800, 400), (1600, 800)] {
            let (layers, _) = t.instantiate((w, h));
            let specs = graphic_specs(&layers, Tick(400), (w, h));
            let [x, y, r, _] = text_ink_bounds(&specs[0]).unwrap();
            let [u, _, v, b] = text_ink_bounds(&specs[1]).unwrap();
            assert!(b < y && (x + r - f64::from(w)).abs() < 1. && (u + v - f64::from(w)).abs() < 1.);
            let mut changed = layers.clone();
            changed[0].params.get_mut("text").unwrap().value = V::Text("A MUCH LONGER TITLE".into());
            for tick in [Tick(300), Tick(400), Tick(500)] {
                let old = graphic_specs(&layers, tick, (w, h));
                let new = graphic_specs(&changed, tick, (w, h));
                let [l, t, r, b] = text_ink_bounds(&old[0]).unwrap();
                let [x, y, right, bottom] = text_ink_bounds(&new[0]).unwrap();
                assert!((right - x) <= (r - l).max(v - u) + 1.);
                assert!((x + right - l - r).abs() < 1. && (y + bottom - t - b).abs() < 1.);
            }
        }
        t.layers[1].params.get_mut("fc_center_rows").unwrap().value = V::Bool(false);
        let after = graphic_specs(&t.layers, Tick(400), (800, 400));
        assert!(before.iter().zip(&after).all(|(a, b)| a.transform.position == b.transform.position));
    }

    #[test]
    fn incomplete_matte_copies_require_a_visible_animated_sibling() {
        use filmcraft_geom::Vec2;
        use filmcraft_project::gtemplate::{ensure_uids, layer_uid};
        let Some(bytes) = crate::graphic_templates::tests::local_template("01-lower-third.mogrt") else { return };
        let source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
        let (g, _) = super::super::mapping::titles(&source, "sample", Tick(800), [1920, 1080]).unwrap();
        let mut t = g.template;
        t.layers.push(t.layers[0].clone());
        ensure_uids(&mut t.layers);
        for (i, l) in t.layers.iter_mut().enumerate() {
            l.params.insert("fc_text_instance".into(), Param::new(V::Text("a".into())));
            l.params.insert("size".into(), Param::new(V::Float(24.)));
            let x = if i == 0 { 2300. } else { 960. };
            let p = l.params.get_mut("position").unwrap();
            p.put_keyframe(Tick(0), V::Vec2(Vec2::new(x, 500.)));
            p.put_keyframe(Tick(800), V::Vec2(Vec2::new(x, 600.)));
        }
        let uid = layer_uid(&t.layers[0]);
        assert!(clipped_copies(&mut t).is_none());
        t.layers[0].params.insert("fc_matte_lost".into(), Param::new(V::Bool(true)));
        clipped_copies(&mut t).unwrap();
        assert_eq!(t.layers.len(), 1);
        assert_eq!(layer_uid(&t.layers[0]), uid);
        assert!(t.controls.iter().all(|c| c.layer == uid));
        assert!(t.layers[0].params["position"].is_animated());
    }

    #[test]
    fn estimated_rows_separate_overlapping_type_without_changing_source_size() {
        use filmcraft_render::graphic_clip::{graphic_specs, layer_bounds};
        let Some(bytes) = crate::graphic_templates::tests::local_template("01-lower-third.mogrt") else { return };
        let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
        let mut extra =
            source.items.iter().find(|i| matches!(i.role, craft_mogrt::Role::Editable { default: craft_mogrt::Value::Text(_), .. })).unwrap().clone();
        extra.id = "second".into();
        source.items.push(extra);
        let (graphic, _) = super::super::mapping::titles(&source, "demo", Tick(super::super::TICKS_PER_SECOND), [800, 400]).unwrap();
        let mut template = graphic.template;
        let pos = template.layers[0].params["position"].clone();
        template.layers[1].params.insert("position".into(), pos);
        for l in &mut template.layers {
            l.params.insert("size".into(), Param::new(V::Float(300.)));
        }
        separate_titles(&mut template).unwrap();
        let specs = graphic_specs(&template.layers, Tick::ZERO, (800, 400));
        assert!(layer_bounds(&specs[0])[3] < layer_bounds(&specs[1])[1]);
        assert_eq!(template.layers[0].params["size"].value, V::Float(300.));
        assert!(separate_titles(&mut template).is_none());
    }

    #[test]
    fn separated_groups_keep_their_internal_spacing_and_do_not_move_animated_text() {
        use filmcraft_render::graphic_clip::{graphic_specs, layer_bounds};
        let Some(bytes) = crate::graphic_templates::tests::local_template("01-lower-third.mogrt") else { return };
        let mut source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
        let mut other =
            source.items.iter().find(|i| matches!(i.role, craft_mogrt::Role::Editable { default: craft_mogrt::Value::Text(_), .. })).unwrap().clone();
        other.id = "second".into();
        source.items.push(other);
        let (g, _) = super::super::mapping::titles(&source, "demo", Tick(super::super::TICKS_PER_SECOND), [800, 400]).unwrap();
        let mut t = g.template;
        for (i, layer) in t.layers.iter_mut().enumerate() {
            layer.params.insert("fc_text_instance".into(), Param::new(V::Text(i.to_string())));
            layer.params.insert("size".into(), Param::new(V::Float(34.)));
            layer.params.insert("position".into(), Param::new(V::Vec2(filmcraft_geom::Vec2::new(400., 200.))));
        }
        let mut animated = t.clone();
        let pos = animated.layers[0].params.get_mut("position").unwrap();
        pos.put_keyframe(Tick::ZERO, V::Vec2(filmcraft_geom::Vec2::new(400., 200.)));
        pos.put_keyframe(Tick(5), V::Vec2(filmcraft_geom::Vec2::new(450., 240.)));
        assert!(separate_instances(&mut animated).is_none());
        for layer in &mut t.layers {
            layer.params.insert("fc_native_mask".into(), Param::new(V::Text("[]".into())));
        }
        assert!(separate_instances(&mut t).is_none());
        for layer in &mut t.layers {
            layer.params.insert("fc_estimated_group_matte".into(), Param::new(V::Bool(true)));
        }
        t.layers.push(t.layers[0].clone());
        filmcraft_project::gtemplate::ensure_uids(&mut t.layers);
        let mut decorated = t.clone();
        decorated.layers.push(graphic::new_shape_layer(0, filmcraft_geom::Vec2::new(10., 10.), filmcraft_geom::Vec2::new(20., 20.), vec![]));
        filmcraft_project::gtemplate::ensure_uids(&mut decorated.layers);
        let mut swatch = decorated.controls[0].clone();
        swatch.layer = filmcraft_project::gtemplate::layer_uid(decorated.layers.last().unwrap());
        swatch.kind = filmcraft_project::gtemplate::ControlKind::Color;
        swatch.id = "contour".into();
        swatch.param = "fill_color".into();
        decorated.controls.push(swatch);
        separate_instances(&mut decorated).unwrap();
        decorated.validate().unwrap();
        assert_eq!(decorated.controls.last().unwrap().id, "contour");
        separate_instances(&mut t).unwrap();
        assert_eq!(decorated.layers[0].params["position"].value, t.layers[0].params["position"].value);
        let specs = graphic_specs(&t.layers, Tick::ZERO, (800, 400));
        assert!(layer_bounds(&specs[0])[3] < layer_bounds(&specs[1])[1]);
        assert_eq!(specs[0].transform.position, specs[2].transform.position);
    }

    #[test]
    fn width_hint_uses_glyph_bounds_for_centered_rows() {
        use filmcraft_render::graphic_clip::{graphic_specs, text_ink_bounds};
        let Some(bytes) = crate::graphic_templates::tests::local_template("01-lower-third.mogrt") else { return };
        let source = craft_mogrt::read(bytes.into(), &Default::default()).unwrap().template;
        let mut t = super::super::mapping::titles(&source, "test", Tick(super::super::TICKS_PER_SECOND), [800, 400]).unwrap().0.template;
        t.layers.push(t.layers[0].clone());
        filmcraft_project::gtemplate::ensure_uids(&mut t.layers);
        for (i, l) in t.layers.iter_mut().enumerate() {
            for key in ["fc_estimated_group_matte", "fc_sibling_width_hint"] {
                l.params.insert(key.into(), Param::new(V::Bool(true)));
            }
            l.params.insert("text".into(), Param::new(V::Text(if i == 0 { "Wide" } else { "Wider" }.into())));
            l.params.insert("size".into(), Param::new(V::Float(50.)));
        }
        let fitted = fit_sibling_width(&t, &[0, 1]).unwrap();
        assert_eq!(fitted.layers.iter().filter(|l| l.params.contains_key("fc_width_follower")).count(), 1);
        t.layers[0].params.insert("fc_title_zoom".into(), Param::new(V::Float(100.)));
        let with_zoom = fit_sibling_width(&t, &[0, 1]).unwrap();
        for (a, b) in fitted.layers.iter().zip(&with_zoom.layers) {
            assert_eq!(a.params.contains_key("fc_width_follower"), b.params.contains_key("fc_width_follower"));
        }
        let specs = graphic_specs(&fitted.layers, Tick::ZERO, (800, 400));
        let [x, _, r, b] = text_ink_bounds(&specs[0]).unwrap();
        let [u, y, v, _] = text_ink_bounds(&specs[1]).unwrap();
        assert!(b < y && ((r - x) - (v - u)).abs() < 1.);
        assert!(((r + x) - (v + u)).abs() < 1.);
    }

    #[test]
    fn estimate_only_a_flat_foreground_away_from_the_border() {
        let mut pixels = vec![0; 64 * 32 * 4];
        assert!(measure(64, 32, &pixels).is_none());
        for y in 10..22 {
            for x in (12..16).chain(48..52) {
                let i = (y * 64 + x) * 4;
                pixels[i..i + 4].fill(255);
            }
        }
        let bounds = measure(64, 32, &pixels).unwrap();
        assert_eq!((bounds.x, bounds.y, bounds.w, bounds.h), (32., 16., 40., 12.));
        pixels[..4].fill(255);
        assert!(measure(64, 32, &pixels).is_none());
        pixels[..4].fill(0);
        for y in 10..22 {
            for x in 48..52 {
                let i = (y * 64 + x) * 4;
                pixels[i..i + 2].fill(0);
            }
        }
        assert!(measure(64, 32, &pixels).is_none());
    }
}
