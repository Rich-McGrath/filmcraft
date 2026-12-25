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

#[cfg(test)]
mod tests {
    use super::*;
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
