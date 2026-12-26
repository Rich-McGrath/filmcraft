//! Optional preview for paired switchable outline families.
use super::{EffectInstance, LayerContent, LayerRaster, LayerSpec, Tick, Xform, bbox_of, layer_local_bounds, layer_matrix, native_mask, premul_linear, xform};
use filmcraft_project::{
    ParamValue as V,
    graphic::{Shadow, is_layer},
};

#[derive(Clone, Copy, Hash)]
pub(super) enum Panel {
    Face,
    Rail,
    BackRail(u32, u32),
    Plate,
    End,
    Reveal(u16),
    Light(u16, u8),
    Shade(usize, [u32; 3]),
}

fn active(e: &EffectInstance, t: Tick) -> bool {
    e.params.get("fc_panel_preview").is_some_and(|p| matches!(p.value_at(t), V::Bool(true)))
}

fn outline(spec: &LayerSpec, m: &Xform, masks: &[native_mask::Sample]) -> [f32; 4] {
    masks
        .first()
        .filter(|mask| mask.outline)
        .and_then(|mask| mask.path(m).bounds())
        .map_or_else(|| bbox_of(m, layer_local_bounds(spec), 0.), |(l, y, r, b)| [l, y, r, b])
}

impl Panel {
    pub(super) fn read(e: &EffectInstance, t: Tick) -> Option<Self> {
        if !active(e, t) {
            return None;
        }
        let value = |k: &str| e.params.get(k)?.value_at(t).as_f64().filter(|v| v.is_finite());
        if let Some(clock) = value("fc_reveal_clock") {
            let reveal = title_progress(clock, value("fc_badge_open")?);
            (reveal < 1.).then_some(Self::Reveal((reveal * 1000.) as u16))
        } else if e.params.contains_key("fc_gradient_radius") {
            let settle = value("fc_light_clock").map_or(0., |time| smooth((time - 11.) / 9.));
            Some(Self::Light(value("fc_badge_light")?.clamp(0., 150.) as u16, (settle * 255.).round() as u8))
        } else if e.params.contains_key("fc_badge_face") {
            Some(Self::Face)
        } else if e.params.contains_key("fc_badge_end") {
            Some(Self::End)
        } else {
            let base = e.params.get("fc_shade_base")?.value.as_color()?;
            let ink = e.params.get("fc_shade_color")?.value_at(t).as_color()?;
            let peak = |c: [f32; 4]| (0..3).max_by(|&i, &j| c[i].total_cmp(&c[j])).unwrap_or(0);
            let channel = peak(base);
            if peak(ink) == channel || base[channel] < 0.08 {
                return None;
            }
            let linear = premul_linear([ink[0], ink[1], ink[2], 1.]);
            let scale = linear[peak(ink)].max(0.01);
            Some(Self::Shade(channel, std::array::from_fn(|i| (linear[i] / scale).to_bits())))
        }
    }
    // Only extend small square faces in the upper foreground. Larger
    // blocks already carry their own perspective geometry.
    pub(super) fn rail(e: &EffectInstance, t: Tick, s: &LayerSpec, masks: &[native_mask::Sample], w: usize, h: usize) -> Option<Self> {
        if !active(e, t) || !matches!(s.content, LayerContent::Shape(_)) || h == 0 {
            return None;
        }
        let [x, y, r, b] = outline(s, &xform(&layer_matrix(s)), masks);
        let side = (r - x) / h as f32;
        if ((r - x) - (b - y)).abs() < 0.08 * (r - x)
            && x < w as f32 * 0.49
            && (-0.44..0.94).contains(&(y / h as f32))
            && (0.032..0.15).contains(&side)
            && x > -0.44 * h as f32
        {
            return Some(Self::BackRail(w as u32, h as u32));
        }
        if (0.22..0.44).contains(&((b - y) / h as f32))
            && (0.34..1.25).contains(&side)
            && ((y + b) * 0.5 / h as f32 - 0.51).abs() < 0.05
            && x < w as f32 * 0.55
            && r > w as f32 * 0.5
        {
            return Some(Self::Plate);
        }
        ((0.035..0.062).contains(&side)
            && ((r - x) - (b - y)).abs() < 0.1 * (r - x)
            && (0.63..0.86).contains(&(x / w as f32))
            && (0.16..0.43).contains(&(y / h as f32)))
        .then_some(Self::Rail)
    }
    pub(super) fn paint(self, r: &mut LayerRaster, spec: &LayerSpec, m: &Xform, masks: &[native_mask::Sample]) {
        if let Self::Shade(channel, tint) = self {
            // Recolor only a residual, saturated dark shade after overlays.
            // Preserve luminance variation and the premultiplied alpha.
            let tint = tint.map(f32::from_bits);
            for pixel in r.img.px.as_chunks_mut::<4>().0 {
                let peak = pixel[channel];
                if peak > 0. && peak < 0.32 * pixel[3] && pixel[(channel + 1) % 3] < peak * 0.55 && pixel[(channel + 2) % 3] < peak * 0.55 {
                    for i in 0..3 {
                        pixel[i] = tint[i] * peak;
                    }
                }
            }
            return;
        }
        let [x, y, right, b] = outline(spec, m, masks);
        let (w, h) = (right - x, b - y);
        if w < 1. || h < 1. {
            return;
        }
        if let Self::BackRail(cw, ch) = self {
            back_rail(r, [x, y, w, h], cw, ch, spec);
            return;
        }
        if matches!(self, Self::Plate) {
            stipple(r, [x, y, w, h]);
            return;
        }
        if matches!(self, Self::Rail) {
            extrude(r, [x, y, w, h]);
            return;
        }
        if let Self::Reveal(visible) = self {
            if visible == 0 {
                r.img.px.fill(0.);
                return;
            }
            let (_, top, _, bottom) = match &spec.content {
                LayerContent::Text(t) => super::render::layout_path(&super::text_layout(t), m).bounds().unwrap_or((x, y, right, b)),
                _ => return,
            };
            let fraction = f32::from(visible) / 1000.;
            let edge = bottom - (bottom - top) * fraction * (0.6 + 0.4 * fraction);
            let rows = ((edge - r.y as f32).round() as usize).min(r.img.h);
            r.img.px[..rows * r.img.w * 4].fill(0.);
            return;
        }
        if let Self::Light(light, settle) = self {
            if light != 0 && spec.appearance.gradient.as_ref().is_some_and(|g| g.radial.is_some()) {
                illuminate(r, [x, y, w, h], f32::from(light) / 100., f32::from(settle) / 255.);
            }
            return;
        }
        let Some(fill) = spec.appearance.fill else {
            return;
        };
        let Some(edge) = spec.appearance.strokes.first() else {
            return;
        };
        let colors = [premul_linear(fill), premul_linear(edge.style.color)];
        let face = matches!(self, Self::Face);
        for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
            let v = ((j as f32 + r.y as f32 + 0.5 - y) / h - 0.5).abs();
            if !face && v > 0.08 {
                continue;
            }
            for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let a = p[3];
                if a <= 0. {
                    continue;
                }
                let dx = i as f32 + r.x as f32 + 0.5 - x;
                let cap = dx.min(w - dx) < (h * 0.15).min(w * 0.16);
                if !face || (v < 0.08 && cap) {
                    p[..3].fill(a);
                } else {
                    let ink = colors[usize::from(cap)];
                    for k in 0..3 {
                        p[k] = ink[k] * a;
                    }
                }
            }
        }
        if face {
            stipple(r, [x, y, w, h]);
        }
    }
}

// Draw the exposed faces behind a small receding square. Clip to the
// canvas, including the case where just the projected sides are visible.
fn back_rail(r: &mut LayerRaster, [x, y, w, h]: [f32; 4], cw: u32, ch: u32, s: &LayerSpec) {
    let left = x.floor().max(0.) as i32;
    let top = y.floor().max(0.) as i32;
    let depth = (cw as f32 - x).min(ch as f32 - y);
    let right = (x + depth + w).ceil().min(cw as f32) as i32;
    let bottom = (y + depth + h).ceil().min(ch as f32) as i32;
    if right <= left || bottom <= top || (right - left) as usize * (bottom - top) as usize > 8 << 20 {
        return;
    }
    let sample = |i: i32, j: i32| {
        if i < 0 || j < 0 || i as usize >= r.img.w || j as usize >= r.img.h {
            return None;
        }
        Some(r.img.px.as_chunks::<4>().0[j as usize * r.img.w + i as usize])
    };
    let center = sample((x + w * 0.5) as i32 - r.x, (y + h * 0.5) as i32 - r.y);
    let Some(ink) = center
        .filter(|c| c[3] > 0.)
        .or_else(|| s.appearance.fill.or_else(|| s.appearance.gradient.as_ref().map(|g| g.start)).map(|c| premul_linear(c).map(|v| v * s.transform.opacity)))
    else {
        return;
    };
    if ink[2] <= ink[0] || ink[3] <= 0. {
        return;
    }
    let mut out = super::Image::new((right - left) as usize, (bottom - top) as usize);
    let pale = ink[2] > 0.28 * ink[3];
    for (j, row) in out.px.chunks_exact_mut(out.w * 4).enumerate() {
        let v = (top + j as i32) as f32 + 0.5 - y;
        let start = (x - left as f32 + v - h - 1.).max(0.) as usize;
        let end = ((x - left as f32 + v + w + 1.) as usize).min(out.w);
        if start >= end {
            continue;
        }
        for (k, p) in row.as_chunks_mut::<4>().0[start..end].iter_mut().enumerate() {
            let u = (left as usize + start + k) as f32 + 0.5 - x;
            if (u < w && v < h) || u < 0. || v < 0. {
                continue;
            }
            let a = (0.5 + (v + w - u).min(u + h - v)).clamp(0., 1.);
            let shade = match (pale, u - w > v - h) {
                (true, true) => 0.92,
                (true, false) => 0.74,
                (false, true) => 0.82,
                (false, false) => 0.5,
            };
            *p = [ink[0] * shade * a, ink[1] * shade * a, ink[2] * shade * a, ink[3] * a];
        }
    }
    super::composite_raster(&mut out, r, -left, -top);
    r.img = out;
    r.x = left;
    r.y = top;
}

fn stipple(r: &mut LayerRaster, [x, y, w, h]: [f32; 4]) {
    let pitch = (h / 65.).max(2.);
    let step = (w / 80.).clamp(1.2 * pitch, 2.25 * pitch);
    for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
        let v = (r.y as f32 + j as f32 - y) / pitch;
        let dy = (v - v.round()).abs();
        if dy > 0.25 {
            continue;
        }
        let phase = (v.round() as i32 & 1) as f32 * 0.5;
        for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if p[3] <= 0. {
                continue;
            }
            let u = (r.x as f32 + i as f32 - x) / step + phase;
            let dx = (u - u.round()) * step / pitch;
            let k = (0.24 - (dx * dx + dy * dy).sqrt()).max(0.) * 0.24;
            let a = p[3];
            for c in &mut p[..3] {
                *c += (a - *c) * k;
            }
        }
    }
}

// Project the cap's sampled paint onto two receding faces. Work in
// premultiplied color and keep the original antialiased cap in front.
fn extrude(r: &mut LayerRaster, [x, y, w, h]: [f32; 4]) {
    let (left, top) = (x - r.x as f32, y - r.y as f32);
    let (cx, cy) = ((left + w * 0.5) as usize, (top + h * 0.5) as usize);
    if cx >= r.img.w || cy >= r.img.h || w > 256. || h > 256. {
        return;
    }
    let ink = r.img.px.as_chunks::<4>().0[cy * r.img.w + cx];
    if ink[3] <= 0. || ink[2] < ink[0] || ink[2] < 0.2 * ink[3] {
        return;
    }
    let len = (w * 12.).ceil() as usize;
    if (r.img.w + len).saturating_mul(r.img.h + len) > 4 << 20 {
        return;
    }
    let mut img = super::Image::new(r.img.w + len, r.img.h + len);
    for (j, row) in img.px.chunks_exact_mut(img.w * 4).enumerate() {
        let dy = j as f32 + 0.5 - top;
        if dy < 0. {
            continue;
        }
        let start = (left + dy - h - 1.).max(0.) as usize;
        let end = ((left + dy + w + 1.) as usize).min(img.w);
        if start >= end {
            continue;
        }
        for (k, p) in row.as_chunks_mut::<4>().0[start..end].iter_mut().enumerate() {
            let dx = (start + k) as f32 + 0.5 - left;
            let depth = (dx - w).max(dy - h);
            if depth <= 0. || dx < 0. {
                continue;
            }
            let a = (0.5 + (dy + w - dx).min(dx + h - dy)).clamp(0., 1.);
            let shade = if dx - w > dy - h { 0.77 } else { 0.38 };
            *p = [ink[0] * shade * a, ink[1] * shade * a, ink[2] * shade * a, ink[3] * a];
        }
    }
    super::composite_raster(&mut img, r, -r.x, -r.y);
    r.img = img;
}

fn palette(effects: &[EffectInstance], t: Tick) -> Option<[[f32; 4]; 2]> {
    let e = effects.iter().find(|e| e.params.contains_key("fc_panel_base"))?;
    let V::Text(k) = &e.params.get("fc_panel_param")?.value else {
        return None;
    };
    Some([e.params.get("fc_panel_base")?.value.as_color()?, e.params.get(k)?.value_at(t).as_color()?])
}

// Preserve relative shading on unlinked artwork in the base color family.
fn relight(ink: &mut [f32; 4], [base, current]: [[f32; 4]; 2]) {
    let peak = |c: [f32; 4]| c[0].max(c[1]).max(c[2]);
    let value = peak(*ink);
    let old = peak(base);
    if old < 0.08 || value < 0.025 || value > 0.85 || ink[3] <= 0. {
        return;
    }
    let error = (0..3).map(|i| (ink[i] / value - base[i] / old).abs()).fold(0_f32, f32::max);
    if error > 0.43 {
        // Deep shades of the same hue lose their secondary channels.
        // Keep unrelated artwork intact when changing the primary swatch.
        let dominant = |c: [f32; 4]| (0..3).max_by(|&i, &j| c[i].total_cmp(&c[j])).unwrap_or(0);
        let channel = dominant(base);
        if current == base || dominant(*ink) != channel || value > old || ink[..3].iter().filter(|&&c| c > 0.65 * value).count() != 1 {
            return;
        }
    }
    let factor = (value / old).min(1.25);
    for i in 0..3 {
        ink[i] = (current[i] * factor * 1.18).clamp(0., 1.);
    }
}

fn backdrop(s: &mut LayerSpec, palette: Option<[[f32; 4]; 2]>, light: f32) {
    let Some(colors) = palette else {
        return;
    };
    let lift = |ink: &mut [f32; 4]| {
        relight(ink, colors);
        let peak = ink[..3].iter().copied().fold(0f32, f32::max);
        let gain = 1. + light * 0.48 * (1. - peak).max(0.);
        for channel in &mut ink[..3] {
            *channel = (*channel * gain).min(1.);
        }
    };
    if let Some(g) = &mut s.appearance.gradient {
        if g.radial.is_some() {
            // Preserve the authored center. Only lift dim inner stops,
            // avoiding clipping a bright replacement swatch.
            let peak = g.start[..3].iter().copied().fold(0f32, f32::max);
            let gain = 1. + (0.82 - peak).clamp(0., 0.3);
            for c in &mut g.start[..3] {
                *c = (*c * gain).min(1.);
            }
            lift(&mut g.end);
            if let Some([_, _, radius]) = &mut g.radial {
                *radius *= 1. + light * 0.32;
            }
            return;
        }
        if let Some(vector) = &mut g.vector {
            for (_, ink) in &mut vector.stops {
                lift(ink);
            }
        }
        lift(&mut g.start);
        lift(&mut g.end);
    } else if let Some(fill) = &mut s.appearance.fill {
        lift(fill);
    }
}

// A soft key light in the upper third and a darker falloff along the top.
// Work in premultiplied linear light and preserve the swatch and coverage.
fn illuminate(r: &mut LayerRaster, [x, y, w, h]: [f32; 4], amount: f32, settle: f32) {
    for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
        let v = (j as f32 + r.y as f32 - y) / h;
        let falloff = 1. - amount * 0.48 * (1. - v * 10.).clamp(0., 1.);
        let dy = (v - 0.17) * 5.;
        for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let u = (i as f32 + r.x as f32 - x) / w;
            let dx = (u - 0.20) * 6.;
            let weight = amount / (1. + dx * dx + dy * dy).powi(2);
            let a = p[3];
            // Model the opposing rim light in the tonal range of the
            // radial paint. Suppress flat gain in the opposite corner.
            let cool = ((p[2] - p[0]) * 8.).clamp(0., 1.);
            let rim = amount * cool * settle * ((u + v * 0.55 - 1.) * 2.).clamp(0., 1.);
            let shade = amount * cool * (1. - u).clamp(0., 1.) * v.clamp(0., 1.) * 0.56;
            for (c, tint) in p[..3].iter_mut().zip([0.09, 0.21, 0.34]) {
                *c = ((*c * (1. + weight * (1.6 - 1.1 * cool * settle) - shade).max(0.) + a * (weight * (0.025 - 0.02 * cool) + rim * tint)) * falloff).min(a);
            }
        }
    }
}

fn title_progress(time: f64, duration: f64) -> f64 {
    if duration <= 0. {
        return 1.;
    }
    // Start with the plate, then hand the line back to its native matte.
    let phase = time / duration;
    if phase < 1. / 3. { 0.16 * smooth((phase - 0.3125) * 48.) } else { 0.16 + 0.84 * smooth((phase - 1. / 3.) * 4.) }
}

fn smooth(x: f64) -> f64 {
    let u = x.clamp(0., 1.);
    u * u * (3. - 2. * u)
}

fn opening(time: f64, duration: f64) -> f64 {
    if duration <= 0. {
        return 1.;
    }
    smooth((time / duration - 0.33) / 0.67)
}

fn adjust_face(s: &mut LayerSpec, rect: [f32; 4], height: f64, width: f64, open: f64) {
    let [x, y, r, b] = rect;
    let center = filmcraft_geom::Vec2::new(f64::from(x + r) * 0.5, f64::from(y + b) * 0.5);
    let scale = (height * 0.31 / f64::from(b - y).max(1.)).clamp(0.65, 1.);
    let tr = &mut s.transform;
    tr.position = center + (tr.position - center) * scale;
    tr.scale.x *= scale;
    tr.scale.y *= scale;
    tr.position.y += (height * 0.51 - center.y).clamp(-height * 0.06, height * 0.06);
    tr.position.x += (width * 0.5 - center.x).clamp(-height * 0.03, height * 0.03);
    let span = f64::from(r - x) * scale;
    tr.position.x += (center.x - tr.position.x + span * 0.35) * (1. - open);
    tr.scale.x *= open.max(0.001);
    tr.opacity *= smooth(open * 8.) as f32;
}

// A perspective rail is made of an axis-aligned end and two diagonal
// faces. Translate the entire family along its vanishing axis, keeping
// the authored paint order so the foreground can still cross the trim.
fn rail_offset([l, y, r, b]: [f32; 4], canvas: (u32, u32), clock: f64) -> f64 {
    let (width, h) = (f64::from(canvas.0), f64::from(canvas.1));
    let (x, top, w, dy) = (f64::from(l) - width * 0.5, f64::from(y), f64::from(r - l), f64::from(b - y));
    if h <= 0. || w <= 0. || dy <= 0. {
        return 0.;
    }
    if x < 0. && (0.03..0.15).contains(&(w / h)) && (w - dy).abs() < w * 0.08 {
        return h * (0.102 + 0.04 * (1. - smooth((clock - 10.) / 15.)));
    }
    let cap = (0.03..0.125).contains(&(w / h)) && (w - dy).abs() < w * 0.12;
    let side = w.max(dy) > h * 0.15 && (w - dy).abs() < h * 0.15;
    if (cap || side) && (0.14..0.66).contains(&(x / h)) && (-0.1..0.67).contains(&(top / h)) && (-0.37..0.34).contains(&((x - top) / h)) {
        return h * (0.118 - 0.024 * smooth((clock - 50.) / 40.));
    }
    0.
}

// A larger block already has two side faces. Move it only if both
// adjacent seams can be identified. In the reverse view the contacting
// corners are at the lower right of the projected faces.
fn align_connected(parts: &[(usize, [f32; 4])], specs: &mut [LayerSpec], reverse: bool, height: f64, clock: f64) {
    let mut done = Vec::new();
    let unit = height as f32;
    for &(i, [l, t, r, b]) in parts {
        let w = r - l;
        let min = if reverse { 0.035 } else { 0.15 };
        if !(min..0.36).contains(&(w / unit)) || (w - (b - t)).abs() > 0.08 * w || done.contains(&i) {
            continue;
        }
        let side = |x: f32, y: f32, sign: f32| {
            parts.iter().find_map(|&(id, [a, c, d, e])| {
                let (ax, ay) = if reverse { (d, e) } else { (a, c) };
                let diff = d - a - (e - c);
                (id != i && !done.contains(&id) && (ax - x).hypot(ay - y) < w * 0.12 && (diff - sign * w).abs() < w * 0.20).then_some(id)
            })
        };
        let sign = if reverse { 1. } else { -1. };
        let (Some(first), Some(second)) = (side(r, t, sign), side(l, b, -sign)) else {
            continue;
        };
        let delta = if reverse { -height * 0.102 } else { height * (0.102 + 0.04 * (1. - smooth((clock - 10.) / 15.))) };
        for id in [i, first, second] {
            specs[id].transform.position.x += delta;
            specs[id].transform.position.y += delta;
            done.push(id);
        }
    }
}

pub(super) fn layout(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), specs: &mut [LayerSpec]) {
    let Some(face) = effects.iter().find(|e| e.params.contains_key("fc_badge_face") && active(e, t)) else {
        return;
    };
    let value = |key: &str| face.params.get(key)?.value_at(t).as_f64().filter(|v| v.is_finite());
    let light = (value("fc_badge_light").unwrap_or_default() / 100.).clamp(0., 1.5) as f32;
    let open = opening(value("fc_badge_clock").unwrap_or(50.), value("fc_badge_open").unwrap_or_default());
    let height = f64::from(canvas.1);
    let layers = || effects.iter().filter(|e| is_layer(e));
    let alternate = layers().zip(specs.iter()).any(|(e, s)| s.enabled && matches!(Panel::read(e, t), Some(Panel::Face)));
    let colors = palette(effects, t);
    let mut parts = Vec::new();
    let mut move_rail = |index: usize, s: &mut LayerSpec, bounds: [f32; 4]| {
        if bounds[0] < canvas.0 as f32 * 0.5 && parts.len() < 256 {
            parts.push((index, bounds));
        }
        if !alternate && let Some(clock) = value("fc_badge_clock") {
            let shift = rail_offset(bounds, canvas, clock);
            s.transform.position.x += shift;
            s.transform.position.y += shift;
        }
    };
    let leading = specs
        .iter()
        .enumerate()
        .filter_map(|(index, s)| {
            let LayerContent::Text(text) = &s.content else { return None };
            (s.enabled && !text.text.trim().is_empty()).then_some((index, f64::from(text.size) * s.transform.scale.y.abs()))
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(index, _)| index);
    for (index, (e, s)) in layers().zip(specs.iter_mut()).enumerate() {
        if !s.enabled || !active(e, t) {
            continue;
        }
        if let LayerContent::Text(text) = &s.content {
            if alternate {
                s.transform.opacity *= smooth((open - 0.52) / 0.43) as f32;
            } else if let Some(clock) = value("fc_badge_clock") {
                let duration = value("fc_badge_open").unwrap_or_default();
                let progress = title_progress(clock, duration);
                // Recover the leading line before the delayed matte opens.
                // Ease back to the authored transform before the plate settles.
                if Some(index) != leading {
                    if duration > 0. {
                        // The smaller line enters once the moving lower matte
                        // clears the baseline, even if its own opacity starts early.
                        s.transform.opacity *= smooth((clock / duration - 0.527) / 0.085) as f32;
                    }
                } else if progress > 0. && progress < 1. && clock > 0. && t.0 > 0 {
                    let lead = (t.0 as f64 / clock) * 4. * (1. - smooth((progress - 0.25) / 0.75));
                    if let Some(ahead) = super::eval_layer(e, Tick(t.0.saturating_add(lead as i64)), canvas)
                        && let Some([_, y, _, b]) = super::text_ink_bounds(&ahead)
                        && b - y > height * 0.06
                    {
                        s.transform.opacity = ahead.transform.opacity;
                    }
                }
                if Some(index) == leading
                    && progress < 1.
                    && progress > 0.
                    && let Some([l, y, r, b]) = super::text_ink_bounds(s)
                    && b - y > height * 0.06
                {
                    let influence = 1. - smooth((progress - 0.25) / 0.75);
                    let center = (l + r) * 0.5;
                    let available = height * (0.25 + 0.6 * progress);
                    let scale = 1. - influence * (1. - (available / (r - l)).min(1.));
                    s.transform.scale.x *= scale;
                    s.transform.position.x = center + (s.transform.position.x - center) * scale;
                    s.transform.position.x += (f64::from(canvas.0) * (0.5 + 0.115 * (1. - progress)) - center) * influence;
                    s.transform.position.y += (height * (0.425 + 0.10 * progress) - b) * influence;
                }
            }
            if s.appearance.shadow.is_none() {
                let unit = (text.size * 0.06).clamp(1., 32.);
                s.appearance.shadow = Some(Shadow { only: false, color: [0., 0., 0., 0.93], offset: (unit * 0.8, unit), size: unit * 0.18, blur: unit * 0.8 });
            }
            continue;
        }
        let kind = Panel::read(e, t);
        if matches!(kind, Some(Panel::End)) {
            if alternate {
                s.enabled = false;
            } else {
                s.transform.position.y += height * 0.09;
                if face.params.contains_key("fc_badge_clock") {
                    s.transform.position.x += height * 0.08;
                }
            }
            continue;
        }
        if !e.params.contains_key("fc_vector_outline") {
            let bounds = bbox_of(&xform(&layer_matrix(s)), layer_local_bounds(s), 0.);
            move_rail(index, s, bounds);
            if !e.params.contains_key("fc_fill_link") {
                backdrop(s, colors, light);
            }
            continue;
        }
        let Some(masks) = native_mask::at(e, t, s) else {
            continue;
        };
        let rect = outline(s, &xform(&layer_matrix(s)), &masks);
        if matches!(kind, Some(Panel::Face)) {
            adjust_face(s, rect, height, f64::from(canvas.0), open);
        } else {
            let [x, y, r, b] = rect.map(f64::from);
            if !alternate
                && (0.23..0.39).contains(&((b - y) / height))
                && r - x > height * 0.48
                && r - x < height * 1.35
                && ((y + b) * 0.5 / height - 0.42).abs() < 0.055
            {
                s.transform.position.y += height * 0.09;
                if face.params.contains_key("fc_badge_clock") {
                    s.transform.position.x += height * 0.08;
                }
            } else {
                move_rail(index, s, rect);
                if !e.params.contains_key("fc_fill_link") && !e.params.contains_key("fc_mid_link") {
                    backdrop(s, colors, light);
                }
            }
        }
    }
    if let Some(clock) = value("fc_badge_clock") {
        align_connected(&parts, specs, alternate, height, clock);
    }
    if !alternate
        && let Some(index) = leading
        && let (Some(clock), Some(duration)) = (value("fc_badge_clock"), value("fc_badge_open"))
        && duration > 0.
        && (0.45..0.9).contains(&(clock / duration))
        && let Some(lower) = super::text_ink_bounds(&specs[index])
    {
        let influence = 1. - smooth((clock / duration - 0.68) / 0.22);
        for (i, s) in specs.iter_mut().enumerate() {
            if i != index
                && s.enabled
                && s.transform.opacity > 0.
                && let Some(upper) = super::text_ink_bounds(s)
            {
                s.transform.position.y -= clearance(upper, lower, height) * influence;
            }
        }
    }
}

// Lift a smaller upper line only when its ink occupies the leading line's
// horizontal range. Avoid moving a duplicate pass or a separate caption.
fn clearance([l, y, r, b]: [f64; 4], [left, top, right, bottom]: [f64; 4], height: f64) -> f64 {
    if l >= right || r <= left || y >= top || b - y >= (bottom - top) * 0.85 {
        return 0.;
    }
    (b - top + height * 0.012).clamp(0., height * 0.055)
}

#[test]
fn upper_line_clearance_respects_disjoint_and_duplicate_rows() {
    let row = [100., 100., 500., 200.];
    assert_eq!(clearance([150., 75., 300., 115.], row, 1000.), 27.);
    assert_eq!(clearance([510., 75., 610., 115.], row, 1000.), 0.);
    assert_eq!(clearance(row, row, 1000.), 0.);
    assert_eq!(clearance([100., 10., 300., 65.], row, 1000.), 0.);
}

#[test]
fn tint_keeps_alpha_and_leaves_unrelated_paints_alone() {
    let colors = [[0., 0.25, 0.5, 1.], [0.8, 0.4, 0., 1.]];
    let mut ink = [0., 0.125, 0.25, 0.4];
    relight(&mut ink, colors);
    assert!(ink[0] > ink[1] && ink[2] == 0. && ink[3] == 0.4);
    let mut red = [0.7, 0., 0., 1.];
    relight(&mut red, colors);
    assert_eq!(red, [0.7, 0., 0., 1.]);
}

#[test]
fn opening_is_bounded_and_can_be_disabled() {
    assert_eq!(opening(0., 0.), 1.);
    assert_eq!(opening(0., 30.), 0.);
    assert_eq!(opening(50., 30.), 1.);
    let samples = (0..=50).map(|i| opening(f64::from(i), 30.)).collect::<Vec<_>>();
    assert!(samples.windows(2).all(|p| p[0] <= p[1]));
}

#[test]
fn title_gate_tracks_speed_and_can_be_disabled() {
    assert_eq!(title_progress(0., 0.), 1.);
    assert_eq!(title_progress(0., 30.), 0.);
    assert_eq!(title_progress(9.25, 30.), 0.);
    let frames = (0..=100).map(|i| title_progress(f64::from(i) * 0.2, 30.)).collect::<Vec<_>>();
    assert!(frames.windows(2).all(|w| w[0] <= w[1]));
    assert!((0.1..0.25).contains(&title_progress(10., 30.)));
    assert_eq!(title_progress(20., 30.), 1.);
    assert_eq!(title_progress(5., 15.), title_progress(10., 30.));
}

#[test]
fn foreground_faces_stay_together_and_clear_the_background() {
    let offset = |b| rail_offset(b, (1600, 900), 50.);
    let cap = offset([1100., 350., 1190., 440.]);
    assert!(cap > 0.);
    assert_eq!(cap, offset([1190., 350., 1570., 820.]));
    assert_eq!(offset([0., 0., 1600., 900.]), 0.);
    assert_eq!(offset([350., 320., 1250., 580.]), 0.);
}

#[test]
fn projected_faces_touch_and_keep_the_cap_color() {
    let mut r = LayerRaster { x: 10, y: 20, img: super::Image::new(4, 4), blend: super::Blend::Normal, encoded_over: false };
    for pixel in r.img.px.as_chunks_mut::<4>().0 {
        *pixel = [0.2, 0.3, 0.5, 1.];
    }
    extrude(&mut r, [10., 20., 4., 4.]);
    let at = |x: usize, y: usize| r.img.px.as_chunks::<4>().0[y * r.img.w + x];
    assert_eq!(at(3, 3), [0.2, 0.3, 0.5, 1.]);
    assert_eq!(at(4, 3)[3], 1.);
    assert_eq!(at(3, 4)[3], 1.);
    assert!(at(4, 3)[2] > at(3, 4)[2]);
    assert_eq!(at(10, 2)[3], 0.);
}

#[test]
fn connected_sides_move_only_as_a_complete_set() {
    let e = filmcraft_project::graphic::new_text_layer("x", filmcraft_geom::Vec2::new(0., 0.), 20.);
    let s = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    let mut layers = vec![s; 3];
    let original = layers[0].transform.position;
    let parts = [(0, [100., 300., 300., 500.]), (1, [300., 300., 700., 900.]), (2, [100., 500., 700., 900.])];
    align_connected(&parts[..2], &mut layers, false, 900., 50.);
    assert!(layers.iter().all(|l| l.transform.position == original));
    align_connected(&parts, &mut layers, false, 900., 50.);
    assert!(layers[0].transform.position.x > original.x);
    assert!(layers.iter().all(|l| l.transform.position == layers[0].transform.position));
}

#[test]
fn dots_keep_coverage_and_clear_pixels() {
    let mut r = LayerRaster { x: 0, y: 0, img: super::Image::new(300, 260), blend: super::Blend::Normal, encoded_over: false };
    for pixel in r.img.px.as_chunks_mut::<4>().0.iter_mut().skip(1) {
        *pixel = [0.1, 0.2, 0.3, 0.5];
    }
    stipple(&mut r, [0., 0., 300., 260.]);
    let pixels = r.img.px.as_chunks::<4>().0;
    assert_eq!(pixels[0], [0.; 4]);
    assert!(pixels[1..].iter().all(|c| c[3] == 0.5));
    assert!(pixels[1..].iter().any(|c| c[0] > 0.1));
}
