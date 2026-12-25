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
        layer.params.insert("fc_fitted_width".into(), Param::new(V::Bool(true)));
        layer.params.insert("fc_fitted_row".into(), Param::new(V::Choice(i as u32)));
        layer.params.insert("fc_fitted_source".into(), layer.params.get("text")?.clone());
    }
    next.validate().ok()?;
    Some(next)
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
        separate_instances(&mut t).unwrap();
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
