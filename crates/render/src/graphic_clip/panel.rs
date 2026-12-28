//! Optional preview for paired switchable outline families.
pub(super) mod sweep;
use super::{EffectInstance, LayerContent, LayerRaster, LayerSpec, Tick, Xform, bbox_of, layer_local_bounds, layer_matrix, native_mask, premul_linear, xform};
use filmcraft_project::{
    ParamValue as V,
    graphic::{Shadow, is_layer},
};

#[derive(Clone, Copy, Hash)]
pub(super) enum Panel {
    Face,
    Rail(Option<(usize, [u32; 3], u8)>),
    BackRail(u32, u32, Option<(usize, [u32; 3], u8)>),
    ReturnFace(u32, u32, u8),
    ReverseRail(Option<(usize, [u32; 3])>),
    Plate,
    End,
    Reveal(u16),
    Light(u16, u8, u8, u8),
    Shade(usize, [u32; 3]),
}

pub(super) fn active(e: &EffectInstance, t: Tick) -> bool {
    e.params.get("fc_panel_preview").is_some_and(|p| matches!(p.value_at(t), V::Bool(true)))
}

// Only a static, unmasked solid carrying the projected lighting clock
// can be the backdrop. A radial fill on moving or masked art follows it.
pub(super) fn fixed_backdrop(e: &EffectInstance, t: Tick, spec: &LayerSpec, canvas: (u32, u32)) -> bool {
    if !e.params.contains_key("fc_light_clock")
        || !active(e, t)
        || !matches!(&spec.content, LayerContent::Shape(s) if s.shape == 0 && s.corner_radius == 0.)
        || spec.appearance.gradient.as_ref().is_none_or(|g| g.radial.is_none() || g.vector.is_some())
        || spec.transform.rotation != 0.
        || e.params.contains_key("fc_native_mask")
        || !e.masks.is_empty()
        || ["position", "anchor", "scale", "scale_width", "rotation", "size"].iter().any(|k| e.params.get(*k).is_some_and(|p| p.is_animated()))
    {
        return false;
    }
    let [l, y, r, b] = bbox_of(&xform(&layer_matrix(spec)), layer_local_bounds(spec), 0.);
    l <= 0.5 && y <= 0.5 && r >= canvas.0 as f32 - 0.5 && b >= canvas.1 as f32 - 0.5
}

#[test]
fn art_flips_keep_the_backdrop_light_fixed_and_reflect_radial_foreground() {
    use filmcraft_geom::Vec2;
    use filmcraft_project::{Param, graphic::new_shape_layer};
    let canvas = (320, 200);
    let mut light = new_shape_layer(0, Vec2::new(160., 100.), Vec2::new(320., 200.), vec![]);
    for (k, v) in [
        ("fc_panel_preview", V::Bool(true)),
        ("fc_light_clock", V::Float(0.)),
        ("fill_kind", V::Choice(1)),
        ("fc_gradient_center", V::Vec2(Vec2::new(60., 40.))),
        ("fc_gradient_radius", V::Float(200.)),
    ] {
        light.params.insert(k.into(), Param::new(v));
    }
    let mut art = light.clone();
    art.params.insert("size".into(), Param::new(V::Vec2(Vec2::new(80., 40.))));
    let mut layers = [light, art];
    let specs = |layers: &[EffectInstance]| super::graphic_specs(layers, Tick::ZERO, canvas);
    let original = specs(&layers);
    for k in ["fc_art_flip_x", "fc_art_flip_y"] {
        layers[0].params.insert(k.into(), Param::new(V::Bool(true)));
    }
    let flipped = specs(&layers);
    assert_eq!(flipped[0].transform, original[0].transform);
    assert_eq!(flipped[1].transform.scale, original[1].transform.scale * -1.);
    layers[0].params.insert("fc_panel_preview".into(), Param::new(V::Bool(false)));
    assert_eq!(specs(&layers)[0].transform.scale, original[0].transform.scale * -1.);
}

fn source_faces(e: &EffectInstance, t: Tick) -> bool {
    e.params.get("fc_source_faces").is_some_and(|v| matches!(v.value_at(t), V::Bool(true)))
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
            Some(Self::Reveal((reveal * 1000.) as u16))
        } else if e.params.contains_key("fc_gradient_radius") {
            let duration = value("fc_badge_open").unwrap_or(30.);
            let (settle, spill, shadow) =
                value("fc_light_clock").map_or((0., 0., 0.), |time| (light_phase(time, duration), opening_spill(time, duration), shadow_phase(time, duration)));
            let phase = |v: f64| (v * 255.).round() as u8;
            Some(Self::Light(value("fc_badge_light")?.clamp(0., 150.) as u16, phase(settle), phase(spill), phase(shadow)))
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
            // Painted shadows encode a fraction of the original swatch's
            // intensity. Normalizing against the replacement would erase
            // the brightness component of a color edit.
            let scale = filmcraft_color::srgb_to_linear(base[channel]);
            Some(Self::Shade(channel, std::array::from_fn(|i| (linear[i] / scale).to_bits())))
        }
    }
    // Only extend small square faces in the upper foreground. Larger
    // blocks already carry their own perspective geometry.
    pub(super) fn rail(e: &EffectInstance, t: Tick, s: &LayerSpec, masks: &[native_mask::Sample], w: usize, h: usize, openness: u8) -> Option<Self> {
        if !active(e, t) || source_faces(e, t) || super::motion_group(e) || !matches!(s.content, LayerContent::Shape(_)) || h == 0 {
            return None;
        }
        let [x, y, r, b] = outline(s, &xform(&layer_matrix(s)), masks);
        let side = (r - x) / h as f32;
        let shade = match Self::read(e, t) {
            Some(Self::Shade(channel, tint)) => Some((channel, tint)),
            _ => None,
        };
        if reverse_cap([x, y, r, b], w, h) {
            return Some(Self::ReverseRail(shade));
        }
        let shade = shade.map(|(channel, tint)| (channel, tint, openness));
        if ((r - x) - (b - y)).abs() < 0.08 * (r - x)
            && x < w as f32 * 0.49
            && y < h as f32 * 0.94
            && (0.032..0.15).contains(&side)
            && projected_visible([x, y, r, b], w, h)
        {
            return Some(Self::BackRail(w as u32, h as u32, shade));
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
            && (0.63..0.96).contains(&(x / w as f32))
            && (0.16..0.43).contains(&(y / h as f32)))
        .then_some(Self::Rail(shade))
        .or_else(|| {
            (masks.first().is_some_and(|m| m.outline) && side > 0.08 && b - y > 0.08 * h as f32 && ((r - x) - (b - y)).abs() < h as f32 * 0.25)
                .then_some(Self::ReturnFace(w as u32, h as u32, openness))
        })
    }
    pub(super) fn paint(self, r: &mut LayerRaster, spec: &LayerSpec, m: &Xform, masks: &[native_mask::Sample]) {
        if let Self::Shade(channel, tint) = self {
            // Recolor only a residual, saturated dark shade after overlays.
            // Preserve luminance variation and the premultiplied alpha.
            let tint = tint.map(f32::from_bits);
            // Limit exposure once for all channels to preserve the hue.
            let limit = 1. / tint[0].max(tint[1]).max(tint[2]).max(1.);
            for pixel in r.img.px.as_chunks_mut::<4>().0 {
                let peak = pixel[channel];
                if peak > 0. && peak < 0.32 * pixel[3] && pixel[(channel + 1) % 3] < peak * 0.55 && pixel[(channel + 2) % 3] < peak * 0.55 {
                    let peak = peak.min(limit * pixel[3]);
                    for i in 0..3 {
                        pixel[i] = (tint[i] * peak).min(pixel[3]);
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
        if let Self::ReturnFace(cw, ch, phase) = self {
            return_face(r, cw as usize, ch as usize);
            // The reflected light becomes visible as the projected side
            // turns out. Include its phase in the raster identity.
            if phase > 0 {
                let gain = f32::from(phase) / 255.;
                for pixel in r.img.px.as_chunks_mut::<4>().0 {
                    reflected_sky(pixel, gain);
                }
            }
            return;
        }
        if let Self::BackRail(_, _, Some((channel, tint, _))) = self {
            Self::Shade(channel, tint).paint(r, spec, m, masks);
        }
        if let Self::BackRail(cw, ch, shade) = self {
            back_rail(r, [x, y, w, h], cw, ch, spec, shade.map(|v| v.2));
            return;
        }
        if let Self::ReverseRail(shade) = self {
            if let Some((channel, tint)) = shade {
                Self::Shade(channel, tint).paint(r, spec, m, masks);
            }
            reverse_rail(r, [x, y, w, h]);
            return;
        }
        if matches!(self, Self::Plate) || (matches!(self, Self::End) && w > h * 1.25) {
            stipple(r, [x, y, w, h]);
            return;
        }
        if let Self::Rail(shade) = self {
            let bounds = [x, y, w, h];
            let cap = rail_cap(r, bounds);
            if let Some((channel, tint, _)) = shade {
                Self::Shade(channel, tint).paint(r, spec, m, masks);
            }
            extrude(r, bounds, shade.map(|v| v.2), cap);
            return;
        }
        if let Self::Reveal(visible) = self {
            if visible == 1000 {
                // The settling highlight illuminates the face without
                // clipping the bottom of the lettering or its shadow.
                highlight_neutrals(r, 0.6);
                return;
            }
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
            light_reveal(r, fraction);
            reveal_rows(r, edge);
            return;
        }
        if let Self::Light(light, settle, spill, shadow) = self {
            if light != 0
                && let Some([cx, cy, _]) = spec.appearance.gradient.as_ref().and_then(|g| g.radial)
            {
                let [l, top, ..] = layer_local_bounds(spec);
                let center = super::apply(m, l + cx, top + cy);
                let opening = OpeningLight { center, phase: f32::from(spill) / 255., shadow: f32::from(shadow) / 255. };
                illuminate(r, [x, y, w, h], f32::from(light) / 100., f32::from(settle) / 255., opening);
            }
            return;
        }
        let face = matches!(self, Self::Face);
        if face {
            let Some(fill) = spec.appearance.fill else { return };
            let Some(edge) = spec.appearance.strokes.first() else { return };
            let colors = [premul_linear(fill), premul_linear(edge.style.color)];
            // The key can only fall across the entire face after the
            // two edges unfold. Keep its contact point on the left.
            let exposed = smooth(f64::from((w / h - 0.35) / 0.5)) as f32;
            for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
                let v = (j as f32 + r.y as f32 + 0.5 - y) / h - 0.5;
                for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let a = p[3];
                    if a <= 0. {
                        continue;
                    }
                    let dx = i as f32 + r.x as f32 + 0.5 - x;
                    let cap = dx.min(w - dx) < (h * 0.15 + (1.5 * h - w).max(0.) * 0.07).min(w * 0.23);
                    let ink = colors[usize::from(cap)];
                    for k in 0..3 {
                        p[k] = ink[k] * a;
                    }
                    if cap {
                        cap_light(p, v);
                    } else {
                        face_light(p, dx / w * exposed, (v + 0.5) * exposed);
                    }
                }
            }
            stipple(r, [x, y, w, h]);
        } else {
            for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
                let v = (j as f32 + r.y as f32 + 0.5 - y) / h - 0.5;
                for p in row.as_chunks_mut::<4>().0 {
                    cap_light(p, v);
                }
            }
        }
    }
}

// A short luminous strip on an end cap has a narrow core and a
// diffuse reflection in the surrounding paint. Apply to the existing
// coverage so antialiased cutouts and the opacity control survive.
fn cap_light(pixel: &mut [f32; 4], distance: f32) {
    let a = pixel[3];
    if a <= 0. {
        return;
    }
    // Soft approach from the lit face, sharp cutoff and a short
    // reflected tail on the underside of the bevel.
    let rise = smooth(f64::from((distance + 0.225) / 0.185)) as f32;
    let cut = 1. - smooth(f64::from((distance - 0.028) / 0.018)) as f32;
    let core = rise * cut;
    let sheen = 0.025 / (1. + ((distance - 0.025) * 13.).powi(2));
    let warm = ((pixel[0] - pixel[2]) / a).clamp(0., 1.);
    let foot = smooth(f64::from((distance - 0.08) / 0.42)) as f32;
    let strength = 1. + warm * (0.25 + foot * 0.65) - (1. - warm) * foot * 0.5;
    pixel[1] += warm * a * (0.25 - 0.26 * distance);
    for c in &mut pixel[..3] {
        let reflected = (*c * strength + a * sheen).clamp(0., a);
        *c = reflected + (a - reflected) * core;
    }
}

#[test]
fn cap_reflection_has_a_soft_shoulder_and_respects_coverage() {
    let sample = |distance, opacity: f32| {
        let mut p = [0.05, 0.35, 0.07, 1.].map(|v| v * opacity);
        cap_light(&mut p, distance);
        p
    };
    assert_eq!(sample(0., 0.5), [0.5; 4]);
    assert!(sample(-0.12, 1.)[0] > sample(0.12, 1.)[0]);
    let shoulder = sample(0.09, 1.);
    assert!(shoulder[1] > shoulder[0] && shoulder[1] < 1.);
    assert!(shoulder[0] > sample(0.2, 1.)[0]);
    assert_eq!(sample(0.09, 0.5), shoulder.map(|v| v * 0.5));
    assert_eq!(sample(0., 0.), [0.; 4]);
}

// Test the full diagonal sweep. A cap can be entirely above and left
// of frame while its receding sides still pass through the image.
fn projected_visible([l, t, r, b]: [f32; 4], w: usize, h: usize) -> bool {
    let enter = (-r).max(-b).max(0.);
    let exit = (w as f32 - l).min(h as f32 - t);
    enter < exit && enter <= 2. * w.max(h) as f32
}

// The narrow square below the title on the left is the near end of a
// reverse extrusion. Keep the rule distinct from the large assembled
// blocks and the upper caps whose faces recede toward the lower right.
fn reverse_cap([l, t, r, b]: [f32; 4], width: usize, height: usize) -> bool {
    let h = height as f32;
    let side = r - l;
    let axis = (l + r - t - b) * 0.5;
    (0.035..0.062).contains(&(side / h))
        && (side - (b - t)).abs() < 0.08 * side
        && (0.10..0.46).contains(&(l / width as f32))
        && (0.62..0.98).contains(&(t / h))
        && (-0.63..-0.10).contains(&(axis / h))
}

// Project toward the top left until the full cross section exits the
// canvas. The top and left faces meet on the diagonal through the
// cap's top-left corner. Sample rendered paint so live swatches follow.
fn reverse_rail(r: &mut LayerRaster, [x, y, w, h]: [f32; 4]) {
    let (cx, cy) = ((x + 0.5 * w) as i32 - r.x, (y + 0.5 * h) as i32 - r.y);
    if cx < 0 || cy < 0 || cx as usize >= r.img.w || cy as usize >= r.img.h {
        return;
    }
    let ink = r.img.px.as_chunks::<4>().0[cy as usize * r.img.w + cx as usize];
    if ink[3] <= 0. {
        return;
    }
    // The lit side of the projected reverse extrusion picks up some
    // white bounce. Preserve the premultiplied cap and neutral swatches.
    let mut ink = ink;
    let alpha = ink[3];
    let bounce = (ink[0] - ink[1].max(ink[2]) * 3.).max(0.);
    for (v, gain) in ink[..3].iter_mut().zip([0.46, 0.24, 0.13]) {
        *v = (*v + bounce * gain).min(alpha);
    }
    let depth = (x + w).min(y + h);
    let left = ((x - depth).floor() as i32).max(0).min(r.x);
    let top = ((y - depth).floor() as i32).max(0).min(r.y);
    let width = r.img.w + (r.x - left) as usize;
    let height = r.img.h + (r.y - top) as usize;
    if width.saturating_mul(height) > 8 << 20 {
        return;
    }
    let mut out = super::Image::new(width, height);
    if out.px.is_empty() {
        return;
    }
    for (j, row) in out.px.chunks_exact_mut(width * 4).enumerate() {
        let dy = y - (top as f32 + j as f32 + 0.5);
        if dy < -h {
            break;
        }
        let seam = x - left as f32 - dy;
        let start = ((seam - h - 1.) as usize).min(width);
        let end = ((seam + w + 1.) as usize).min(width);
        for (k, p) in row.as_chunks_mut::<4>().0[start..end].iter_mut().enumerate() {
            let u = (start + k) as f32 + 0.5 - seam;
            if dy <= 0. && u >= dy {
                continue;
            }
            let a = (0.5 + (w - u).min(u + h)).clamp(0., 1.);
            let shade = if u >= 0. { 0.92 } else { 0.55 };
            *p = [ink[0] * shade * a, ink[1] * shade * a, ink[2] * shade * a, ink[3] * a];
        }
    }
    super::composite_raster(&mut out, r, -left, -top);
    r.img = out;
    r.x = left;
    r.y = top;
}

// The pale sides face the same cool environment as the lower rim.
// Use the reflected fraction of the pigment already on the surface,
// including any lighting applied to its swatch. A white highlight
// has no headroom and a neutral or warm face reflects no blue tint.
fn reflected_sky(pixel: &mut [f32; 4], gain: f32) {
    let [r, g, b, a] = *pixel;
    if a <= 0. || r <= 0.12 * a || !(r < g && g < b) || b >= a {
        return;
    }
    let pale = ((r / a - 0.12) * 8.).min(1.);
    let bounce = pale * (b - r) / b * (a - b) * gain;
    for (c, gain) in pixel[..3].iter_mut().zip(sweep::COOL_REFLECTION) {
        *c += bounce * gain;
    }
}

#[test]
fn projected_shadow_picks_up_cool_light_without_changing_coverage() {
    let sample = |mut pixel| {
        reflected_sky(&mut pixel, 1.);
        pixel
    };
    for ink in [[0.; 4], [0.45; 4], [0.5, 0.3, 0.25, 0.6], [0.01, 0.08, 0.21, 0.5], [0.8, 0.9, 1., 1.]] {
        assert_eq!(sample(ink), ink);
    }
    let ink = [0.35, 0.42, 0.5, 1.];
    let lit = sample(ink);
    let mut rising = ink;
    reflected_sky(&mut rising, 0.);
    assert_eq!(rising, ink);
    reflected_sky(&mut rising, 0.5);
    assert!(rising[2] > ink[2] && rising[2] < lit[2]);
    assert_eq!(lit[3], ink[3]);
    assert!(lit[2] < lit[3] && lit[2] - ink[2] > lit[1] - ink[1] && lit[1] - ink[1] > lit[0] - ink[0]);
    assert_eq!(sample(ink.map(|v| v * 0.5)), lit.map(|v| v * 0.5));
}

fn projected_edge(r: &LayerRaster, left: bool, h: f32) -> Option<(i32, [f32; 4])> {
    let trace = |y: i32| {
        let row = usize::try_from(y - r.y).ok()?;
        if row >= r.img.h {
            return None;
        }
        let span = r.img.px.as_chunks::<4>().0.get(row * r.img.w..(row + 1) * r.img.w)?;
        let pale = |p: &[f32; 4]| p[3] > 0.5 && p[0] > 0.24 * p[3] && p[2] > p[0] && p[1] > p[0];
        let i = if left { span.iter().rposition(pale)? } else { span.iter().position(pale)? };
        let j = if left { i.saturating_sub(2) } else { (i + 2).min(span.len() - 1) };
        pale(&span[j]).then_some((r.x + i as i32 - y, span[j]))
    };
    let anchor = (h * if left { 0.34 } else { 0.84 }) as i32;
    let step = ((h * 0.06) as i32).max(1);
    // When a moving side is clipped above or below the usual sample
    // line, move both samples onto the remaining edge. Require a third
    // agreeing point for the extrapolation outside the original span.
    let last = r.y + r.img.h as i32 - 1;
    if last - r.y < step {
        return None;
    }
    let y = anchor.clamp(r.y, last - step);
    let (axis, ink) = trace(y)?;
    let (other, _) = trace(y + step)?;
    if y != anchor && (axis - trace(y + step / 2)?.0).abs() > 1 {
        return None;
    }
    let zone = if left { -0.26..-0.11 } else { 0.59..0.82 };
    if (axis - other).abs() > 2 || !zone.contains(&(axis as f32 / h)) {
        return None;
    }
    Some((axis, ink))
}

// Extend the missing side of a pale projected rail. Require two
// separated scanlines with a common diagonal edge before extrapolating.
// Work behind the original ink so the cap and its antialiasing survive.
fn return_face(r: &mut LayerRaster, cw: usize, ch: usize) {
    if ch < 32 || cw < 32 || r.img.w < 2 || r.img.h < 2 {
        return;
    }
    let h = ch as f32;
    let left = r.x < (cw / 2) as i32;
    let Some((axis, ink)) = projected_edge(r, left, h) else { return };
    let width = if left { 0.18 * h } else { 0.10 * h };
    let join = (h * 0.014).round().max(1.) as i32;
    let start = if left { 0 } else { (0.75 * h) as i32 };
    let end = if left { r.y + r.img.h as i32 } else { ch as i32 };
    let x0 = r.x.min((start + axis - if left { 0 } else { width.ceil() as i32 }).max(0));
    let x1 = (r.x + r.img.w as i32).max((end + axis + if left { width.ceil() as i32 } else { 0 }).min(cw as i32));
    let y0 = r.y.min(start);
    let y1 = (r.y + r.img.h as i32).max(end);
    if (x1 - x0) as i64 * (y1 - y0) as i64 > 8 << 20 {
        return;
    }
    let mut img = super::Image::new((x1 - x0) as usize, (y1 - y0) as usize);
    for j in start..end {
        let edge = j + axis;
        let exposure = if left && (j as f32) < h * 0.15 { 0.36 + 1.35 * j as f32 / h } else { 1. };
        let a = if left { edge - join } else { edge - width.ceil() as i32 };
        let b = if left { edge + width.ceil() as i32 } else { edge + (h * 0.008).ceil() as i32 };
        for i in a.max(x0)..b.min(x1) {
            let d = (i - edge).unsigned_abs() as f32;
            let gain = if left { if d < width * 0.5 { [0.60, 0.76, 0.90] } else { [0.97, 1., 1.] } } else { [0.65, 0.69, 0.82] };
            let alpha = (width - d + 0.5).clamp(0., 1.);
            let index = ((j - y0) as usize * img.w + (i - x0) as usize) * 4;
            for k in 0..3 {
                img.px[index + k] = ink[k] * gain[k] * alpha * exposure;
            }
            img.px[index + 3] = ink[3] * alpha;
        }
    }
    // The side used to infer the projection can have a short
    // triangular overhang above the cap. Trim only that overhang.
    if left {
        for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
            let y = r.y + j as i32;
            if y as f32 >= h * 0.335 {
                break;
            }
            let edge = y + axis - r.x;
            let count = (edge + 1).max(0) as usize;
            if count <= r.img.w {
                let from = count.saturating_sub(width.ceil() as usize);
                row[from * 4..count * 4].fill(0.);
            }
        }
    }
    // Suppress the old outer shadow where an adjoining side now
    // covers it. Keep the original cap and the exposed perimeter.
    for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
        let y = r.y + j as i32;
        if y < start || y >= end {
            continue;
        }
        let edge = y + axis - r.x;
        let (lo, hi) = if left { (edge + 1, edge + 2 * join) } else { (edge - 2 * join, edge) };
        let lo = lo.clamp(0, r.img.w as i32) as usize;
        let hi = hi.clamp(0, r.img.w as i32) as usize;
        for v in row[lo * 4..hi * 4].as_chunks_mut::<4>().0 {
            if v[3] < 0.95 && v[0] < 0.18 * v[3] {
                *v = [0.; 4];
            }
        }
    }
    super::composite_raster(&mut img, r, -x0, -y0);
    r.x = x0;
    r.y = y0;
    r.img = img;
}

// Draw the exposed faces behind a small receding square. Clip to the
// canvas, including the case where just the projected sides are visible.
fn back_rail(r: &mut LayerRaster, [x, y, w, h]: [f32; 4], cw: u32, ch: u32, s: &LayerSpec, phase: Option<u8>) {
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
    let Some(ink) = center.filter(|c| c[3] > 0.).or_else(|| {
        // A gradient replaces the plain fill. Its midpoint remains
        // available even when the cap has no on-screen sample.
        let color = s.appearance.gradient.as_ref().map(|g| std::array::from_fn(|i| (g.start[i] + g.end[i]) * 0.5)).or(s.appearance.fill)?;
        Some(premul_linear(color).map(|v| v * s.transform.opacity))
    }) else {
        return;
    };
    if ink[3] <= 0. || (phase.is_none() && ink[2] <= ink[0]) {
        return;
    }
    let mut out = super::Image::new((right - left) as usize, (bottom - top) as usize);
    let pale = rail_peak(ink, phase) > 0.28 * ink[3];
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
            let a = (0.5 + (v + w - u).min(u + h - v)).clamp(0., 1.) * (f32::from(phase.unwrap_or(255)) / 255.);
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

// A saturated enamel face reflects more of its dominant channel than
// the shadowed sides. Work on premultiplied ink, leaving the white
// registration marks, neutral paint and transparent edges intact.
fn enamel([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    if a <= 0. {
        return [r, g, b, a];
    }
    let cool = ((b - r.max(g)) * 12. / a).clamp(0., 1.);
    let warm = ((r - g.max(b)) * 2. / a).clamp(0., 1.);
    [(r * (1. + warm * 0.17)).min(a), (g * (1. - cool * 0.45) + warm * 0.032 * r).min(a), (b * (1. + cool * 0.25 - warm * 0.65)).min(a), a]
}

#[test]
fn enamel_preserves_neutrals_and_coverage() {
    for c in [[0.; 4], [0.25; 4], [0.35, 0.35, 0.35, 0.5]] {
        assert_eq!(enamel(c), c);
    }
    for c in [[0.1, 0.15, 0.42, 0.5], [0.8, 0.01, 0.04, 1.]] {
        let ink = enamel(c);
        assert_eq!(ink[3], c[3]);
        assert!(ink[..3].iter().all(|v| (0.0..=c[3]).contains(v)));
        assert_eq!(enamel(c.map(|v| v * 0.5)), ink.map(|v| v * 0.5));
    }
}

// The panel's key falls away from the upper left. Shade the diffuse
// pigment before applying the reflected dots. Preserve the neutral
// component and the antialiased coverage of the painted face.
fn face_light(p: &mut [f32; 4], u: f32, v: f32) {
    let [r, g, b, a] = *p;
    if a <= 0. {
        return;
    }
    let weight = ((r - g.max(b)) * 2. / a).clamp(0., 1.);
    let dx = (u - 0.1).max(0.);
    let dy = (v - 0.1).max(0.);
    let falloff = 1. / (1. + 1.6 * dx * dx + 0.6 * dy * dy);
    let shade = 1. + (falloff - 1.) * weight;
    p[0] *= shade;
    p[1] *= shade;
    p[2] *= shade * shade;
}

#[test]
fn face_light_follows_local_coordinates_and_respects_alpha() {
    for mut p in [[0.; 4], [0.25; 4], [0.07, 0.1, 0.25, 0.5]] {
        let original = p;
        face_light(&mut p, 1., 1.);
        assert_eq!(p, original);
    }
    let mut warm = [0.39, 0.03, 0.02, 0.5];
    let mut partial = warm.map(|c| c * 0.5);
    face_light(&mut warm, 0.9, 0.5);
    face_light(&mut partial, 0.9, 0.5);
    assert!(warm[0] < 0.39 && warm[3] == 0.5);
    assert_eq!(partial, warm.map(|c| c * 0.5));
}

// Stagger specular dots in plate space so their spacing follows the opening.
fn stipple(r: &mut LayerRaster, [x, y, w, h]: [f32; 4]) {
    let pitch = (h / 65.).max(2.);
    let step = (w / 80.).clamp(1.2 * pitch, 2.25 * pitch);
    for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
        let v = (r.y as f32 + j as f32 - y) / pitch;
        let dy = (v - v.round()).abs();
        let phase = (v.round() as i32 & 1) as f32 * 0.5;
        for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let a = p[3];
            if a <= 0. {
                continue;
            }
            *p = enamel(*p);
            if dy > 0.32 {
                continue;
            }
            let u = (r.x as f32 + i as f32 - x) / step + phase;
            let dx = (u - u.round()) * step / pitch;
            let k = ((0.32 - (dx * dx + dy * dy).sqrt()) * pitch).clamp(0., 1.);
            // Tint the reflected light with the surface color.
            let warm = ((p[0] - p[2]) / a).clamp(0., 1.);
            for (c, bias) in p[..3].iter_mut().zip([0., -0.08, 0.10]) {
                *c += (a - *c) * k * (0.024 + 4.8 * *c / a + bias * warm).clamp(0., 0.8);
            }
        }
    }
}

// Project the cap's sampled paint onto two receding faces. Work in
// premultiplied color and keep the original antialiased cap in front.
pub(super) fn rail_open(effects: &[EffectInstance], t: Tick) -> u8 {
    let Some(face) = effects.iter().find(|e| e.params.contains_key("fc_badge_face") && active(e, t)) else { return 0 };
    let value = |k: &str| face.params.get(k)?.value_at(t).as_f64();
    if !live_rails() {
        return 0;
    }
    (255. * opening(value("fc_badge_clock").unwrap_or(50.), value("fc_badge_open").unwrap_or(0.))).round() as u8
}
fn live_rails() -> bool {
    static LIVE: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("FILMCRAFT_LEGACY_RAILS").as_deref() != Some(std::ffi::OsStr::new("1")));
    *LIVE
}
// Geometry is determined by the cap and projected edge. Paint can
// switch hue without disconnecting the two adjoining faces.
fn rail_peak(ink: [f32; 4], phase: Option<u8>) -> f32 {
    if phase.is_some() { ink[0].max(ink[1]).max(ink[2]) } else { ink[2] }
}
// Determine the lip geometry before a swatch edit changes the exposure.
fn rail_cap(r: &LayerRaster, [x, y, w, h]: [f32; 4]) -> Option<(usize, [f32; 4])> {
    let (left, top) = (x - r.x as f32, y - r.y as f32);
    let (cx, cy) = ((left + w * 0.5) as usize, (top + h * 0.5) as usize);
    if cx >= r.img.w || cy >= r.img.h || w > 256. || h > 256. {
        return None;
    }
    let index = cy * r.img.w + cx;
    Some((index, r.img.px.as_chunks::<4>().0[index]))
}
fn extrude(r: &mut LayerRaster, [x, y, w, h]: [f32; 4], phase: Option<u8>, cap: Option<(usize, [f32; 4])>) {
    let Some((cap, original)) = cap else { return };
    let (left, top) = (x - r.x as f32, y - r.y as f32);
    let ink = r.img.px.as_chunks::<4>().0[cap];
    if ink[3] <= 0. || (phase.is_none() && ink[2] <= ink[0]) {
        return;
    }
    // The recessed channel has a lip outside the square cap.
    // Open that lip gradually along the receding faces.
    let lip = if rail_peak(original, phase) < original[3] * 0.2 { w * 0.11 } else { 0. };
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
        let flare = lip * (dy / h).clamp(0., 1.);
        let start = (left + dy - h - flare - 1.).max(0.) as usize;
        let end = ((left + dy + w + flare + 1.) as usize).min(img.w);
        if start >= end {
            continue;
        }
        for (k, p) in row.as_chunks_mut::<4>().0[start..end].iter_mut().enumerate() {
            let dx = (start + k) as f32 + 0.5 - left;
            let depth = (dx - w).max(dy - h);
            if depth <= 0. || dx < 0. {
                continue;
            }
            let a = (0.5 + flare + (dy + w - dx).min(dx + h - dy)).clamp(0., 1.) * (f32::from(phase.unwrap_or(255)) / 255.);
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

// As the plate opens, the softbox descends from the header toward the
// upper trim. Separate the narrow moving highlight from the diffuse
// ceiling reflection. Keep both in linear color with premultiplied alpha.
fn light_phase(clock: f64, duration: f64) -> f64 {
    if duration <= 0. { 1. } else { smooth((clock * 30. / duration - 11.) / 9.) }
}

// The flag travels with the trim. Wait for the key to reach it, then
// soften the shadow into place over half the remaining opening time.
fn shadow_phase(clock: f64, duration: f64) -> f64 {
    if duration <= 0. { 1. } else { smooth((clock / duration - 2. / 3.) * 6.) }
}

#[test]
fn wall_shadow_waits_for_the_moving_key_and_follows_opening_speed() {
    for t in 0..=30 {
        let clock = f64::from(t);
        if light_phase(clock, 30.) < 1. {
            assert_eq!(shadow_phase(clock, 30.), 0.);
        }
        assert_eq!(shadow_phase(clock, 30.), shadow_phase(clock * 2., 60.));
    }
    assert!(shadow_phase(22., 30.) < shadow_phase(24., 30.));
    assert_eq!(shadow_phase(0., 0.), shadow_phase(30., 30.));
}

// Before the plate opens the whole backing receives soft light. Hand
// it over to the narrow trim reflection over the first third of the
// opening, following the same editable clock as the foreground.
fn opening_spill(clock: f64, duration: f64) -> f64 {
    static DISABLED: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("FILMCRAFT_DISABLE_OPENING_LIGHT").as_deref() == Some(std::ffi::OsStr::new("1")));
    if *DISABLED || duration <= 0. { 0. } else { 1. - smooth(clock * 3. / duration) }
}

#[derive(Default, Clone, Copy)]
struct OpeningLight {
    center: (f32, f32),
    phase: f32,
    shadow: f32,
}

// A broad source lights the sides of the backing too. Integrating the
// cosine-weighted inverse square law over a parallel disk of radius and
// height one gives (1 - d² / sqrt(4 + d⁴)) / 2. Normalize to unit peak
// to preserve the two-stop exposure at the edited ramp center.
fn diffuse_light(p: &mut [f32; 4], distance_squared: f32, strength: f32) {
    let [r, g, b, a] = *p;
    if a <= 0. || !(0.0..=f32::MAX.sqrt()).contains(&distance_squared) {
        return;
    }
    let disk = 1. - distance_squared / (4. + distance_squared * distance_squared).sqrt();
    let irradiance = strength * disk;
    let luma = filmcraft_color::luma709(r, g, b);
    let gloss = luma * (luma / a);
    // Blend toward the same cool tint as the trim in the penumbra.
    // The central reflection and the neutral gloss remain unfiltered.
    let cool = ((b - r) / b.max(f32::EPSILON)).clamp(0., 1.);
    let green = 1. - 0.36 * cool * (1. - disk * disk);
    for (c, tint) in p[..3].iter_mut().zip([1., green, 1.]) {
        *c = (*c + (3. * *c * tint + gloss) * irradiance).min(a);
    }
}

#[test]
fn broad_light_preserves_neutrals_and_reaches_the_edge_of_the_disk() {
    let source = [0.12, 0.12, 0.12, 1.];
    let sample = |distance_squared| {
        let mut p = source;
        diffuse_light(&mut p, distance_squared, 1.);
        assert_eq!(p[0], p[1]);
        assert_eq!(p[1], p[2]);
        p[0] - source[0]
    };
    let peak = sample(0.);
    let edge = sample(1.);
    assert!(edge > peak * 0.5 && edge < peak);
    assert!(sample(4.) < edge);
    let mut black = [0., 0., 0., 0.5];
    diffuse_light(&mut black, 0., 1.5);
    assert_eq!(black, [0., 0., 0., 0.5]);
}

#[test]
fn light_follows_the_editable_opening() {
    assert_eq!(light_phase(15., 30.), light_phase(20., 40.));
    assert_eq!(light_phase(0., 0.), 1.);
    assert_eq!(opening_spill(0., 0.), 0.);
    assert_eq!(opening_spill(5., 30.), opening_spill(8., 48.));
    assert_eq!(opening_spill(12., 30.), 0.);
}

#[test]
fn opening_light_tracks_the_local_gradient_center_and_coverage() {
    use filmcraft_geom::Vec2;
    use filmcraft_project::{Param, graphic::new_shape_layer};
    let mut e = new_shape_layer(0, Vec2::new(8.5, 11.5), Vec2::new(9., 7.), vec![]);
    e.params.insert("fill_kind".into(), Param::new(V::Choice(1)));
    e.params.insert("fc_gradient_radius".into(), Param::new(V::Float(7.)));
    let mut sample = |cx, opacity: f32| {
        e.params.insert("fc_gradient_center".into(), Param::new(V::Vec2(Vec2::new(cx, 3.5))));
        let spec = super::eval_layer(&e, Tick::ZERO, (20, 20)).unwrap();
        let ink = [0.03, 0.07, 0.19, 1.].map(|v| v * opacity);
        let mut r = LayerRaster { x: 4, y: 8, img: super::Image::filled(9, 7, ink), blend: super::Blend::Normal, encoded_over: false };
        Panel::Light(100, 0, 255, 0).paint(&mut r, &spec, &xform(&layer_matrix(&spec)), &[]);
        r.img
    };
    let left = sample(2.5, 1.);
    assert!(left.get(2, 3)[1] > left.get(3, 3)[1]);
    assert_eq!(left.get(2, 5), left.get(4, 3));
    let right = sample(6.5, 0.5);
    assert!(right.get(6, 3)[2] > right.get(2, 3)[2]);
    assert_eq!(right.get(6, 3), left.get(2, 3).map(|v| v * 0.5));
    assert_eq!(sample(6.5, 0.).get(6, 3), [0.; 4]);
}

// Projected extent of the lamp flag and its softer reflected shadow.
fn flag_coverage(u: f32) -> (f32, f32) {
    (((u - 0.54) * 3.5).clamp(0., 1.), ((u - 0.30) * 2.5).clamp(0., 1.))
}

const TRIM_LIP: f32 = 0.145;
const TRIM_SOFTNESS: f32 = 0.015;

fn trim_beam(u: f32, v: f32) -> (f32, f32) {
    let lateral = (u - 0.20) * 4.4;
    let distance = (v - TRIM_LIP) * 5.;
    (lateral, 1. / (1. + lateral * lateral + distance * distance).powi(2))
}

// Once the key has passed behind the trim its opening is the visible
// source. Project the same light onto the wall from the lip instead of
// moving its brightest point down with the hidden lamp. The wall catches
// a broad diffuse reflection and the glossy paint a narrower highlight.
fn trim_light(ink: [f32; 4], u: f32, v: f32, amount: f32, cool: f32, warm: f32) -> [f32; 3] {
    let (right, side) = flag_coverage(u);
    let exposed = smooth(f64::from((v - TRIM_LIP) / TRIM_SOFTNESS)) as f32;
    let (lateral, beam) = trim_beam(u, v);
    let flag = 1. - 0.72 * right;
    // Only indirect light reaches above the lip. The ceiling retains
    // a small reflection directly over the lamp but no wall highlight.
    let dx = (u - 0.30) * 4.4;
    let transmission = 1. / (1. + dx * dx).powi(2);
    let ceiling = 1. - (0.44 + 0.24 * side) * (1. - transmission * transmission);
    // The amber ceiling reflects the diffuse source directly above
    // the lip. The physical flag obscures the wall for either paint.
    let amber_ceiling = 0.34 + 0.66 / (1. + lateral * lateral).powi(2);
    let blue = [1., 0.64, 1.12];
    let key = [0.8, 3.6, 2.15];
    let amber = [1.65, 1.25, 0.];
    let specular = ink[3] * beam * beam;
    std::array::from_fn(|i| {
        let surface = ink[i];
        let cold_wall = flag * (1. + key[i] * beam);
        let cold = blue[i] * (ceiling + exposed * (cold_wall - ceiling));
        let hot_wall = flag * (surface * (1. + amber[i] * beam) + specular * [0.015, 0.02, 0.5][i]);
        let hot = surface * amber_ceiling * (1. - exposed) + exposed * hot_wall;
        (surface + amount * (cool * surface * (cold - 1.) + warm * (hot - surface))).clamp(0., ink[3])
    })
}

// The opposing lamp is visible in the lower coating after it clears
// the trim. Use the upper lamp's footprint mirrored across the backing.
// Add diffuse return in the local pigment and a small neutral reflection
// from the clear coat. The edge sweep itself is shaded separately.
fn warm_floor(p: &mut [f32; 4], u: f32, v: f32, gain: f32) {
    if gain <= 0. || v <= 1. - TRIM_LIP - TRIM_SOFTNESS || p[3] <= 0. {
        return;
    }
    let visible = smooth(f64::from((v - (1. - TRIM_LIP - TRIM_SOFTNESS)) / TRIM_SOFTNESS)) as f32;
    let (_, beam) = trim_beam(1. - u, 1. - v);
    let strength = visible * beam * gain;
    let alpha = p[3];
    for c in &mut p[..3] {
        *c = (*c + (*c + 0.04 * alpha) * strength).min(alpha);
    }
}

#[test]
fn opposing_lamp_follows_the_amber_paint_and_the_flag_blocks_both_families() {
    let gold = [0.18, 0.09, 0.002, 0.5];
    let sample = |mut ink, u, v, gain| {
        warm_floor(&mut ink, u, v, gain);
        ink
    };
    let peak = sample(gold, 0.8, 0.9, 1.);
    assert!(peak[0] > peak[1] && peak[1] > gold[1] && peak[3] == gold[3]);
    assert!(peak[0] > sample(gold, 0.2, 0.9, 1.)[0]);
    assert_eq!(sample(gold, 0.8, 0.9, 0.), gold);
    assert_eq!(sample(gold, 0.8, 0.6, 1.), gold);
    assert_eq!(sample(gold.map(|v| v * 0.5), 0.8, 0.9, 1.), peak.map(|v| v * 0.5));
    for ink in [gold, [0.001, 0.08, 0.16, 0.5]] {
        let wall = upper_light(ink, 0.95, 0.25, 1., 1., 1.);
        assert!(wall[1] < ink[1]);
        assert_eq!(upper_light(ink, 0.95, 0.25, 1., 0., 1.), ink[..3]);
    }
}

fn upper_light(ink: [f32; 4], u: f32, v: f32, settle: f32, amount: f32, projection: f32) -> [f32; 3] {
    let [r, g, b, a] = ink;
    let cool = ((b - r) / b.max(0.001) * 2.).clamp(0., 1.);
    let warm = ((r - b) / r.max(0.001) * 2.).clamp(0., 1.);
    if projection == 1. {
        return trim_light(ink, u, v, amount, cool, warm);
    }
    let ceiling = (1. - ((v - 0.14) / 0.13).clamp(0., 1.)).powi(2);
    let dx = (u - (0.26 + settle * 0.04)) * 4.4;
    let dy = (v - (0.145 + settle * 0.135)) * 9.;
    let focus = (1. - ceiling * settle) / (1. + dx * dx + dy * dy).powi(2);
    let (right, side) = flag_coverage(u);
    let shadow = ceiling * (settle * (0.44 + 0.24 * side) + (1. - settle) * 0.30 * side);
    // The trim shadows the ceiling except directly above the light.
    // Project the key's lateral falloff onto that surface, so a change
    // of swatch cannot put the entire header in shade or full light.
    let transmission = projection / (1. + dx * dx).powi(2);
    let shadow = shadow * (1. - transmission);
    // As the key descends, cool light spills over the left wall.
    // Preserve the dark right wall behind the foreground extrusions.
    let left = (1. - u * 2.4).clamp(0., 1.);
    let flag = 1. - 0.72 * right * (1. - settle * ceiling) - 0.34 * left * ceiling * (1. - settle);
    let diffuse = a * settle * left * (1. - 0.8 * ceiling) / (1. + ((v - 0.26) * 7.).powi(2));
    let blue = [1., 0.64, 1.12];
    let key = [0.8, 3.6 - 2.45 * settle, 2.15 - 1.12 * settle];
    let amber = [1.65, 3.55 - 1.25 * settle, 0.];
    let bounce = [0.34, 0.16, 0.];
    let specular = [0.015, 0.02, 0.20 - 0.16 * settle];
    let base = [r, g, b];
    let moving = std::array::from_fn(|i| {
        let cold = base[i] * (blue[i] * flag * (1. - shadow + key[i] * focus) - 1.) + diffuse * [0.047, 0.25, 0.34][i];
        let reflected = a * (bounce[i] * (1. - settle) * ceiling * side + specular[i] * (focus + 0.5 * ceiling * transmission));
        let hot = base[i] * ((0.12 - 0.78 * settle + 0.66 * transmission) * ceiling + amber[i] * focus) + reflected;
        (base[i] + amount * (cool * cold + warm * hot)).clamp(0., a)
    });
    if projection == 0. {
        return moving;
    }
    let reflected = trim_light(ink, u, v, amount, cool, warm);
    std::array::from_fn(|i| moving[i] + projection * (reflected[i] - moving[i]))
}

#[test]
fn the_trim_occludes_the_settled_key_and_casts_a_falling_reflection() {
    for (ink, channel) in [([0.002, 0.04, 0.10, 0.5], 2), ([0.12, 0.065, 0.002, 0.5], 0)] {
        let sample = |u, v| upper_light(ink, u, v, 1., 1., 1.);
        let peak = sample(0.2, 0.16);
        assert!(peak[channel] > sample(0.2, 0.14)[channel]);
        assert!(peak[channel] > sample(0.2, 0.25)[channel]);
        assert!(sample(0.2, 0.25)[channel] > sample(0.2, 0.35)[channel]);
        assert!(peak[channel] > sample(0.6, 0.16)[channel]);
        assert_eq!(upper_light(ink, 0.2, 0.16, 1., 0., 1.), ink[..3]);
        assert_eq!(upper_light(ink.map(|c| c * 0.5), 0.2, 0.16, 1., 1., 1.), peak.map(|c| c * 0.5));
    }
    assert_eq!(upper_light([0.3, 0.3, 0.3, 0.5], 0.2, 0.16, 1., 1., 1.), [0.3; 3]);
}

// An amber backing catches a short specular reflection before the key
// descends onto the trim. Restrict the reflection to the warm backing,
// leaving the cool family and the dark strip beyond the light unchanged.
fn header_reflection(p: &mut [f32; 4], u: f32, v: f32, gain: f32) {
    let [r, g, b, a] = *p;
    if gain <= 0. || a <= 0. || g <= b || r <= g {
        return;
    }
    let dx = (u - 0.285) * 3.6;
    let dy = (v - 0.145) * 7.;
    let spot = (1. - dx * dx - dy * dy).max(0.);
    let amber = ((g - b) * 4. / a).clamp(0., 1.);
    let strength = (gain * amber * spot * 1.55).min(1.);
    for (c, reflectance) in p[..3].iter_mut().zip([1., 0.88, 0.20]) {
        *c += (a - *c) * reflectance * strength;
    }
}

// A soft key light in the upper third and a darker falloff along the top.
// Work in premultiplied linear light and preserve the swatch and coverage.
fn illuminate(r: &mut LayerRaster, [x, y, w, h]: [f32; 4], amount: f32, settle: f32, opening: OpeningLight) {
    use rayon::prelude::*;
    let (rx, ry) = (r.x as f32, r.y as f32);
    let spill = amount * opening.phase;
    let amount = amount - spill;
    let inverse_height = 1. / h;
    let legacy = std::env::var_os("FILMCRAFT_LEGACY_RIM").as_deref() == Some(std::ffi::OsStr::new("1"));
    r.img.px.par_chunks_exact_mut(r.img.w * 4).with_min_len(16).enumerate().for_each(|(j, row)| {
        let vertical = ((j as f32 + ry + 0.5 - opening.center.1) * inverse_height).powi(2);
        let v = (j as f32 + ry - y) / h;
        let falloff = 1. - amount * 0.48 * (1. - v * 10.).clamp(0., 1.);
        let dy = (v - 0.17) * 5.;
        let upper = ((0.44 - v) / 0.14).clamp(0., 1.);
        let upper = upper * upper * (3. - 2. * upper);
        for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            if spill > 0. {
                let horizontal = (i as f32 + rx + 0.5 - opening.center.0) * inverse_height;
                diffuse_light(p, vertical + horizontal * horizontal, spill);
                if amount == 0. {
                    continue;
                }
            }
            let u = (i as f32 + rx - x) / w;
            let warm_bias = ((p[0] - p[2]) / p[0].max(0.001) * 2.).clamp(0., 1.);
            // The incoming specular pass uses the lower light. Return
            // the whole header to the ceiling model as the key settles.
            let upper = upper * (1. - warm_bias * (1. - opening.shadow) * (1. - smooth(f64::from((v - 0.16) / 0.10)) as f32));
            let key = if upper > 0. && p[3] > 0. {
                let key = upper_light(*p, u, v, settle, amount, opening.shadow);
                if upper == 1. {
                    p[..3].copy_from_slice(&key);
                    continue;
                }
                key
            } else {
                [0.; 3]
            };
            let dx = (u - 0.20) * 6.;
            let weight = amount / (1. + dx * dx + dy * dy).powi(2);
            let a = p[3];
            // Model the opposing rim light in the tonal range of the
            // radial paint. Suppress flat gain in the opposite corner.
            let cool = ((p[2] - p[0]) * 8.).clamp(0., 1.);
            let rim = amount * cool * settle * ((u + v * 0.55 - 1.) * 2.).clamp(0., 1.);
            // The grazing light should follow the backing's reflectance
            // rather than whitening the unlit edges of a dark gradient.
            let rim = if legacy { rim } else { rim * (p[2] / a.max(0.0001)).clamp(0., 1.).sqrt() };
            let shade = amount * cool * (1. - u).clamp(0., 1.) * v.clamp(0., 1.) * 0.56;
            // Retain the blue floor in the shadows without changing
            // the exposure of a warm replacement swatch.
            let lower = ((v - 0.45) * 2.).clamp(0., 1.);
            // Continue the upper light's flag down the backing. Occlude
            // both direct and reflected light on the wall, tapering the
            // shadow out before the floor's separate grazing reflection.
            let (right, side) = flag_coverage(u);
            let blocked = 1. - (1. - right).powi(2);
            let occlusion = 0.72 * cool * blocked + 0.36 * warm_bias * side;
            let wall = 1. - (amount * opening.shadow * occlusion * (1. - lower.powi(4))).min(1.);
            let gain = [1., 1. - amount * 0.36 * cool, 1. + cool * amount * (0.12 + 0.18 * lower)];
            for (i, (c, tint)) in p[..3].iter_mut().zip([0.09, 0.21, 0.34]).enumerate() {
                let base = *c * (1. + weight * (1.6 - 1.1 * cool * settle) - shade).max(0.) * gain[i];
                *c = ((base + a * (weight * (0.025 - 0.02 * cool) + rim * tint)) * falloff * wall).min(a);
                *c += (key[i] - *c) * upper;
            }
            if warm_bias > 0. && opening.shadow > 0. {
                warm_floor(p, u, v, amount * warm_bias * opening.shadow);
            }
            if warm_bias > 0. && settle < 1. && v < 0.29 {
                header_reflection(p, u, v, amount * warm_bias * (1. - settle));
            }
        }
    });
}

#[test]
fn opening_reflection_is_local_and_preserves_premultiplied_color() {
    let gold = [0.36, 0.19, 0.02, 0.5];
    let sample = |mut p, u, gain| {
        header_reflection(&mut p, u, 0.145, gain);
        p
    };
    assert_eq!(sample(gold, 0.285, 0.), gold);
    assert_eq!(sample(gold, 0.8, 1.), gold);
    let blue = [0.02, 0.19, 0.36, 0.5];
    assert_eq!(sample(blue, 0.285, 1.), blue);
    let lit = sample(gold, 0.285, 1.5);
    assert_eq!(lit[3], gold[3]);
    assert!(lit[0] <= lit[3] && lit[1] > gold[1] && lit[2] > gold[2]);
}

#[test]
fn cool_backdrop_keeps_the_opening_right_wall_in_shadow() {
    let ink = [0.01, 0.08, 0.24, 0.5];
    let right = upper_light(ink, 0.9, 0.22, 0., 1., 0.);
    let left = upper_light(ink, 0.1, 0.22, 1., 1., 1.);
    assert!(right[2] < ink[2] * 0.6);
    assert!(left[1] > ink[1]);
    assert_eq!(upper_light(ink, 0.9, 0.22, 0., 0., 0.), ink[..3]);
}

#[test]
fn moving_key_reaches_the_trim_and_tracks_warm_and_cool_paint() {
    for ink in [[0.002, 0.06, 0.21, 0.5], [0.18, 0.09, 0.002, 0.5]] {
        let upper = upper_light(ink, 0.26, 0.145, 0., 1., 0.);
        let settled = upper_light(ink, 0.26, 0.145, 1., 1., 1.);
        let trim = upper_light(ink, 0.30, 0.28, 1., 1., 1.);
        assert!(upper[1] > settled[1] && trim[1] > settled[1]);
        assert!(upper.into_iter().chain(trim).all(|c| (0.0..=ink[3]).contains(&c)));
        assert_eq!(upper_light(ink, 0.26, 0.145, 0., 0., 0.), ink[..3]);
    }
    assert_eq!(upper_light([0.; 4], 0.3, 0.28, 1., 1., 1.), [0.; 3]);
}

#[test]
fn settled_light_reaches_the_header_and_shades_the_wall_above_the_floor() {
    let sample = |ink, x, y, settle| {
        let mut r = LayerRaster { x, y, img: super::Image::filled(1, 1, ink), blend: super::Blend::Normal, encoded_over: false };
        illuminate(&mut r, [0., 0., 100., 100.], 1., settle, OpeningLight { shadow: settle, ..OpeningLight::default() });
        r.img.get(0, 0)
    };
    let amber = [0.21, 0.09, 0.002, 0.5];
    let blue = [0.002, 0.06, 0.21, 0.5];
    assert!(sample(blue, 30, 10, 1.)[2] > blue[2]);
    assert!(sample(amber, 90, 10, 1.)[0] < sample(amber, 90, 10, 0.)[0]);
    for (ink, channel) in [(amber, 0), (blue, 2)] {
        let center = sample(ink, 30, 10, 1.);
        let edge = sample(ink, 90, 10, 1.);
        assert!(edge[channel] < center[channel]);
        let wall = sample(ink, 90, 65, 1.);
        assert!(wall[channel] < sample(ink, 90, 65, 0.)[channel]);
        assert!(wall[channel] < sample(ink, 90, 98, 1.)[channel]);
        for p in [center, edge, wall] {
            assert_eq!(p[3], ink[3]);
            assert!(p[..3].iter().all(|c| (0.0..=ink[3]).contains(c)));
        }
    }
}

#[test]
fn directional_light_respects_alpha_and_disabled_control() {
    let mut r = LayerRaster { x: 0, y: 0, img: super::Image::new(6, 4), blend: super::Blend::Normal, encoded_over: false };
    for (i, p) in r.img.px.as_chunks_mut::<4>().0.iter_mut().enumerate().skip(1) {
        *p = if i % 2 == 0 { [0.04, 0.16, 0.43, 0.5] } else { [0.48, 0.19, 0.01, 0.5] };
    }
    let original = r.img.px.clone();
    illuminate(&mut r, [0., 0., 6., 4.], 0., 1., OpeningLight::default());
    assert_eq!(r.img.px, original);
    illuminate(&mut r, [0., 0., 6., 4.], 1.5, 1., OpeningLight::default());
    assert_ne!(r.img.px, original);
    for (a, b) in r.img.px.as_chunks::<4>().0.iter().zip(original.as_chunks::<4>().0) {
        assert_eq!(a[3], b[3]);
        assert!(a[..3].iter().all(|v| (0.0..=a[3]).contains(v)));
    }
}

// Partially revealed bright neutral ink is lit by the edge of the
// entering plate. Leave colored lettering and the dark shadow alone.
fn light_reveal(r: &mut LayerRaster, progress: f32) {
    let strength = (1. - smooth(f64::from((progress - 0.2) / 0.45))) as f32;
    highlight_neutrals(r, strength);
}

fn highlight_neutrals(r: &mut LayerRaster, strength: f32) {
    if strength <= 0. {
        return;
    }
    for pixel in r.img.px.as_chunks_mut::<4>().0 {
        let [red, green, blue, a] = *pixel;
        let low = red.min(green).min(blue);
        let high = red.max(green).max(blue);
        if a <= 0. || low < 0.32 * a || high - low > 0.09 * a {
            continue;
        }
        let gain = 1. + strength * ((low / a - 0.32) * 5.).clamp(0., 1.);
        for v in &mut pixel[..3] {
            *v = (*v * gain).min(a);
        }
    }
}

#[test]
fn matte_highlight_preserves_shadow_alpha_and_chroma() {
    let mut r = LayerRaster { x: 0, y: 0, img: super::Image::new(3, 1), blend: super::Blend::Normal, encoded_over: false };
    r.img.px.copy_from_slice(&[0.3, 0.3, 0.3, 0.5, 0.04, 0.04, 0.04, 0.5, 0.7, 0.4, 0.5, 1.]);
    let src = r.img.px.clone();
    light_reveal(&mut r, 1.);
    assert_eq!(r.img.px, src);
    light_reveal(&mut r, 0.16);
    assert_eq!(&r.img.px[..4], &[0.5; 4]);
    assert_eq!(&r.img.px[4..], &src[4..]);
}
// The moving matte crosses the ink in device space. Scale both color
// and coverage in its boundary row instead of jumping a full pixel.
fn reveal_rows(r: &mut LayerRaster, edge: f32) {
    let cut = (edge - r.y as f32).clamp(0., r.img.h as f32);
    let stride = r.img.w * 4;
    let first = cut as usize;
    r.img.px[..first * stride].fill(0.);
    let keep = 1. - cut.fract();
    if first < r.img.h && keep < 1. {
        for v in &mut r.img.px[first * stride..(first + 1) * stride] {
            *v *= keep;
        }
    }
}

#[test]
fn reveal_uses_local_origin_and_fractional_coverage() {
    let mut r = LayerRaster { x: 9, y: -2, img: super::Image::new(2, 3), blend: super::Blend::Normal, encoded_over: false };
    for p in r.img.px.as_chunks_mut::<4>().0 {
        *p = [0.5, 0.25, 0., 0.5];
    }
    reveal_rows(&mut r, -0.75);
    let px = r.img.px.as_chunks::<4>().0;
    assert_eq!(px[1], [0.; 4]);
    assert_eq!(px[2], [0.375, 0.1875, 0., 0.375]);
    assert_eq!(px[5], [0.5, 0.25, 0., 0.5]);
    reveal_rows(&mut r, 12.);
    assert!(r.img.px.iter().all(|v| *v == 0.));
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

// The end pieces move away from their common axis while the plate
// unfolds. Apply the change before the established group translation.
fn open_ends(e: &EffectInstance, t: Tick, s: &mut LayerSpec, height: f64, width: f64, entrance: f64) {
    if entrance > 0.
        && let Some(masks) = native_mask::at(e, t, s)
    {
        let rect = outline(s, &xform(&layer_matrix(s)), &masks);
        spread_ends(s, rect, height, width, entrance);
    }
}

fn spread_ends(s: &mut LayerSpec, rect: [f32; 4], height: f64, width: f64, amount: f64) {
    let [l, t, r, b] = rect.map(f64::from);
    if amount <= 0. || height <= 0. || b <= t || r <= l {
        return;
    }
    let x = (l + r) * 0.5;
    let axis = width * 0.5 + height * 0.085;
    let tr = &mut s.transform;
    let single = (r - l) < (b - t) * 0.5;
    let sx = 1. + amount * if single { 0.46 } else { 0.34 };
    tr.position.x = x + (tr.position.x - x) * sx;
    if single {
        tr.position.x += (x - axis) * 0.32 * amount;
    }
    tr.scale.x *= sx;
    tr.position.y += height * 0.025 * amount;
}

// A rectangular backing can be clipped by an animated matte. Measure
// its visible outline instead of registering the full uncropped layer.
fn register_backing(e: &EffectInstance, t: Tick, s: &mut LayerSpec, bounds: [f32; 4], height: f64, entrance: f64) -> bool {
    let m = xform(&layer_matrix(s));
    if let Some(masks) = native_mask::at(e, t, s) {
        if let Some(rect) = native_mask::clip_bounds(&masks, &m, bounds)
            && fit_backing(s, rect.map(f64::from), height, entrance)
        {
            return true;
        }
        for mask in masks {
            if let Some((l, t, r, b)) = mask.path(&m).bounds()
                && fit_backing(s, [l, t, r, b].map(f64::from), height, entrance)
            {
                return true;
            }
        }
    }
    fit_backing(s, bounds.map(f64::from), height, entrance)
}

// The bevel around the backing can extend past the front mask. Fit
// both to one opening rather than leaving the larger one at its origin.
fn fit_backing(s: &mut LayerSpec, rect: [f64; 4], height: f64, amount: f64) -> bool {
    let [l, t, r, b] = rect;
    if height <= 0. || amount <= 0. {
        return false;
    }
    if (0.44..0.52).contains(&((b - t) / height)) && (0.36..1.28).contains(&((r - l) / height)) && ((b + t) * 0.5 / height - 0.4).abs() < 0.075 {
        let center = (b + t) * 0.5;
        let tr = &mut s.transform;
        let k = 1. + (height * 0.38 / (b - t) - 1.) * amount;
        tr.position.y = center + (tr.position.y - center) * k + (height * 0.512 - center) * amount;
        tr.scale.y *= k;
        tr.position.x += height * 0.06 * amount;
        return true;
    }
    early_plate(s, rect, height, amount)
}

// Keep the animated plate registered to the moving end caps even
// before its outline reaches the settled aspect ratio.
fn early_plate(s: &mut LayerSpec, [l, t, r, b]: [f64; 4], height: f64, amount: f64) -> bool {
    if amount <= 0.
        || height <= 0.
        || !(0.32..0.44).contains(&((b - t) / height))
        || !(0.34..1.24).contains(&((r - l) / height))
        || ((t + b) * 0.5 / height - 0.4).abs() > 0.062
    {
        return false;
    }
    let tr = &mut s.transform;
    let x = (l + r) * 0.5;
    let y = (t + b) * 0.5;
    let sx = 1. + amount * (0.60 * height / (r - l) - 1.).clamp(-0.08, 0.29);
    let sy = 1. + amount * (0.38 * height / (b - t) - 1.).clamp(-0.10, 0.1);
    let settled = if (b - t) < height * 0.39 && (r - l) > height * 0.48 && (y / height - 0.42).abs() < 0.055 { 1. - amount } else { 0. };
    tr.position.x = x + (tr.position.x - x) * sx + height * (0.08 * settled + 0.071 * amount);
    tr.position.y = y + (tr.position.y - y) * sy + height * 0.09 * settled + (height * 0.512 - y) * amount;
    tr.scale.x *= sx;
    tr.scale.y *= sy;
    true
}

// The bevel and the matte can have different authored bounds. Once
// the bracket pair separates, use its inner span as a shared aperture.
fn aperture(ends: &[[f32; 4]]) -> Option<[f64; 4]> {
    let &[a, b] = ends else { return None };
    let [left, right] = if a[0] < b[0] { [a, b] } else { [b, a] };
    let [l, y, r, b] = left.map(f64::from);
    let [l2, y2, r2, b2] = right.map(f64::from);
    let h = b.min(b2) - y.max(y2);
    if h <= 0. || r >= l2 || (b - b2).abs().max((y - y2).abs()) > h * 0.1 || ![r - l, r2 - l2].iter().all(|w| (0.1..0.55).contains(&(w / h))) {
        return None;
    }
    let mid = (b.min(b2) + y.max(y2)) * 0.5;
    Some([(l + r) * 0.5, mid - h * 0.44, (l2 + r2) * 0.5, mid + h * 0.46])
}

fn fit_aperture(s: &mut LayerSpec, rect: [f32; 4], target: [f64; 4], amount: f64) -> bool {
    let [l, y, r, b] = rect.map(f64::from);
    let [x, top, right, bottom] = target;
    let tr = &mut s.transform;
    if amount <= 0. || tr.rotation.abs() > 0.001 || r <= l || b <= y {
        return false;
    }
    let (sx, sy) = ((right - x) / (r - l), (bottom - top) / (b - y));
    if !(0.60..1.35).contains(&sx) || !(0.60..1.35).contains(&sy) || (x + right - l - r).abs().max((top + bottom - y - b).abs()) > (bottom - top) {
        return false;
    }
    tr.position.x += (x + (tr.position.x - l) * sx - tr.position.x) * amount;
    tr.position.y += (top + (tr.position.y - y) * sy - tr.position.y) * amount;
    tr.scale.x *= 1. + (sx - 1.) * amount;
    tr.scale.y *= 1. + (sy - 1.) * amount;
    true
}

#[test]
fn paired_brackets_register_backing_without_moving_unrelated_art() {
    use filmcraft_geom::Vec2;
    let pair = [[80., 10., 90., 50.], [10., 10., 20., 50.]];
    assert!(aperture(&pair[..1]).is_none());
    assert!(aperture(&[pair[0], pair[0]]).is_none());
    let target = aperture(&pair).unwrap();
    let e = filmcraft_project::graphic::new_shape_layer(0, Vec2::new(60., 30.), Vec2::new(100., 50.), Vec::new());
    let mut s = super::eval_layer(&e, Tick::ZERO, (160, 90)).unwrap();
    let rect = [10., 5., 110., 55.];
    let before = s.transform.clone();
    assert!(!fit_aperture(&mut s, rect, target, 0.));
    assert!(!fit_aperture(&mut s, [0., 0., 160., 90.], target, 1.));
    assert_eq!(s.transform, before);
    assert!(fit_aperture(&mut s, rect, target, 1.));
    assert!((s.transform.position.x - 50.).abs() < 1e-6);
    assert!((s.transform.position.y - 30.4).abs() < 1e-6);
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
    let inset = height * 0.015 * smooth((open - 0.5) * 2.);
    tr.position.x += (width * 0.5 + inset - center.x).clamp(-height * 0.03, height * 0.03);
    let span = f64::from(r - x) * scale;
    tr.position.x += (center.x - tr.position.x + span * 0.35) * (1. - open);
    tr.scale.x *= open.max(0.001);
    let lift = 1. - smooth((open - 0.35) / 0.48);
    let mid = center.y + (height * 0.51 - center.y).clamp(-height * 0.06, height * 0.06);
    tr.position.y += (tr.position.y - mid) * lift * 0.20;
    tr.scale.y *= 1. + lift * 0.22;
    tr.opacity *= smooth(open * 8.) as f32;
}

// A perspective rail is made of an axis-aligned end and two diagonal
// faces. Translate the entire family along its vanishing axis, keeping
// the authored paint order so the foreground can still cross the trim.
fn bank_offset(height: f64, clock: f64) -> f64 {
    height * (0.102 + 0.04 * (1. - smooth((clock - 10.) / 15.)))
}

fn rail_offset([l, y, r, b]: [f32; 4], canvas: (u32, u32), clock: f64) -> f64 {
    let (width, h) = (f64::from(canvas.0), f64::from(canvas.1));
    let (x, top, w, dy) = (f64::from(l) - width * 0.5, f64::from(y), f64::from(r - l), f64::from(b - y));
    if h <= 0. || w <= 0. || dy <= 0. {
        return 0.;
    }
    if x < 0. && (0.03..0.15).contains(&(w / h)) && (w - dy).abs() < w * 0.08 {
        return bank_offset(h, clock);
    }
    let cap = (0.03..0.125).contains(&(w / h)) && (w - dy).abs() < w * 0.12;
    let side = w.max(dy) > h * 0.15 && (w - dy).abs() < h * 0.15;
    if (cap || side)
        && (0.14..0.66).contains(&(x / h))
        && (-0.1..0.67).contains(&(top / h))
        && ((-0.37..0.34).contains(&((x - top) / h)) || (cap && w / h < 0.062 && (0.34..0.53).contains(&((x - top) / h))))
    {
        return h * (0.118 - 0.024 * smooth((clock - 50.) / 40.));
    }
    0.
}

// A larger block already has two side faces. Move it only if both
// adjacent seams can be identified. In the reverse view the contacting
// corners are at the lower right of the projected faces.
fn align_connected(parts: &[(usize, [f32; 4])], specs: &mut [LayerSpec], reverse: bool, height: f64, clock: f64, amount: f64) -> Vec<usize> {
    let mut done = Vec::new();
    if amount <= 0. {
        return done;
    }
    let unit = height as f32;
    for &(i, [l, t, r, b]) in parts {
        let w = r - l;
        // A cap entering through the top edge can be smaller than the
        // near bank's blocks. Require the same pair of adjoining seams.
        let min = if reverse {
            0.035
        } else if t < 0. && l > unit {
            0.10
        } else {
            0.15
        };
        if !(min..0.36).contains(&(w / unit)) || (w - (b - t)).abs() > 0.08 * w || done.contains(&i) {
            continue;
        }
        // Collect all paint passes at each seam before moving anything.
        // Clipping can shorten one projected axis. In that case require
        // both seams and a common far corner instead of relying on aspect.
        let mut first = Vec::new();
        let mut second = Vec::new();
        let mut compound = Vec::new();
        let mut family = Vec::new();
        let sign = if reverse { 1. } else { -1. };
        for &(id, [a, c, d, e]) in parts {
            if done.contains(&id) {
                continue;
            }
            if (a - l).hypot(c - t) <= w * 0.05 && (d - r).hypot(e - b) <= w * 0.05 {
                family.push(id);
                continue;
            }
            let (ax, ay, fx, fy) = if reverse { (d, e, a, c) } else { (a, c, d, e) };
            if (d - a).min(e - c) < w * 0.1 {
                continue;
            }
            let diff = d - a - (e - c);
            // A single silhouette covering both faces starts at the
            // outermost corner of the cap, not at either exposed seam.
            let (near_x, near_y) = if reverse { (r, b) } else { (l, t) };
            if (ax - near_x).hypot(ay - near_y) <= w * 0.06 && diff.abs() < w * 0.12 && (d - a).min(e - c) > w * 1.5 {
                compound.push(id);
            } else if (ax - r).hypot(ay - t) < w * 0.12 {
                first.push((id, fx, fy, (diff - sign * w).abs() < w * 0.20));
            } else if (ax - l).hypot(ay - b) < w * 0.12 {
                second.push((id, fx, fy, (diff + sign * w).abs() < w * 0.20));
            }
        }
        let caps = family.len();
        family.extend(compound);
        for &(a, x, y, exact) in &first {
            for &(b, u, v, other) in &second {
                if (exact && other) || (x - u).hypot(y - v) <= w * 0.12 {
                    if !family.contains(&a) {
                        family.push(a);
                    }
                    if !family.contains(&b) {
                        family.push(b);
                    }
                }
            }
        }
        if family.len() == caps {
            continue;
        }
        let delta = bank_offset(height, clock);
        // Reverse-view caps have a wider horizontal inset. Apply the
        // correction to the whole extrusion, preserving its diagonal.
        let (dx, dy) = if reverse { (-height * 0.112, -height * 0.085) } else { (delta, delta) };
        for id in family {
            specs[id].transform.position.x += dx * amount;
            specs[id].transform.position.y += dy * amount;
            done.push(id);
        }
    }
    done
}

fn fit_entering_title(s: &mut LayerSpec, canvas: (u32, u32), progress: f64, leading: bool) {
    let height = f64::from(canvas.1);
    if leading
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

// Recovered extended faces and estimated projections occupy the same
// space. With panel preview off, leave source visibility unchanged.
fn needs_projection(e: &EffectInstance, s: &mut LayerSpec, t: Tick) -> bool {
    if !s.enabled || !active(e, t) {
        return false;
    }
    if e.params.contains_key("fc_extended_outline") {
        s.enabled = source_faces(e, t);
        return false;
    }
    // Bounds-based plate or rail placement would add a second motion
    // to an already positioned nested shape. Keep the individual paint
    // and color controls, and leave unrelated preview geometry alone.
    !super::motion_group(e) || !matches!(s.content, LayerContent::Shape(_)) || e.params.contains_key("fc_badge_face") || e.params.contains_key("fc_badge_end")
}

#[test]
fn nested_motion_never_acquires_an_estimated_rail_at_a_matching_position() {
    use filmcraft_project::Param;
    let mut layer = filmcraft_project::graphic::new_shape_layer(0, filmcraft_geom::Vec2::new(40., 40.), filmcraft_geom::Vec2::new(10., 10.), Vec::new());
    layer.params.insert("fc_panel_preview".into(), Param::new(V::Bool(true)));
    let mut spec = super::eval_layer(&layer, Tick::ZERO, (100, 100)).unwrap();
    assert!(Panel::rail(&layer, Tick::ZERO, &spec, &[], 100, 100, 255).is_some());
    layer.params.insert("fc_motion_group".into(), Param::new(V::Bool(true)));
    assert!(!needs_projection(&layer, &mut spec, Tick::ZERO));
    assert!(spec.enabled && Panel::rail(&layer, Tick::ZERO, &spec, &[], 100, 100, 255).is_none());
}

#[test]
fn extended_faces_follow_preview_without_reenabling_hidden_layers() {
    use filmcraft_project::Param;
    let mut e = filmcraft_project::graphic::new_shape_layer(0, filmcraft_geom::Vec2::new(10., 10.), filmcraft_geom::Vec2::new(10., 10.), Vec::new());
    for (panel, source, enabled, expected) in [(true, false, true, false), (true, true, true, true), (false, false, true, true), (true, true, false, false)] {
        for (k, v) in [("fc_panel_preview", panel), ("fc_source_faces", source), ("fc_extended_outline", true)] {
            e.params.insert(k.into(), Param::new(V::Bool(v)));
        }
        let mut spec = super::eval_layer(&e, Tick::ZERO, (80, 80)).unwrap();
        spec.enabled = enabled;
        assert!(!needs_projection(&e, &mut spec, Tick::ZERO));
        assert_eq!(spec.enabled, expected);
    }
}

pub(super) fn layout(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), specs: &mut [LayerSpec]) {
    let Some(face) = effects.iter().find(|e| e.params.contains_key("fc_badge_face") && active(e, t)) else {
        return;
    };
    let value = |key: &str| face.params.get(key)?.value_at(t).as_f64().filter(|v| v.is_finite());
    let light = (value("fc_badge_light").unwrap_or_default() / 100.).clamp(0., 1.5) as f32;
    let open = opening(value("fc_badge_clock").unwrap_or(50.), value("fc_badge_open").unwrap_or_default());
    let entrance =
        value("fc_badge_clock").zip(value("fc_badge_open")).filter(|(_, d)| *d > 0.).map_or(0., |(clock, d)| 1. - smooth((clock / d - 1. / 3.) / 0.15));
    let height = f64::from(canvas.1);
    let layers = || effects.iter().filter(|e| is_layer(e));
    let alternate = layers().zip(specs.iter()).any(|(e, s)| s.enabled && matches!(Panel::read(e, t), Some(Panel::Face)));
    let colors = palette(effects, t);
    let mut ends = Vec::new();
    let mut backings = Vec::new();
    let mut parts = Vec::new();
    let mut move_rail = |index: usize, s: &mut LayerSpec, bounds: [f32; 4]| {
        if parts.len() < 256 {
            parts.push((index, bounds));
            return;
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
        if !needs_projection(e, s, t) {
            continue;
        }
        if let LayerContent::Text(text) = &s.content {
            let size = text.size;
            if alternate {
                s.transform.opacity *= smooth((open - 0.66) / 0.29) as f32;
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
                        s.transform.opacity = (ahead.transform.opacity * (1. + 0.9 * entrance as f32)).min(1.);
                    }
                }
                fit_entering_title(s, canvas, progress, Some(index) == leading);
            }
            if s.appearance.shadow.is_none() {
                let unit = (size * if alternate { 0.035 } else { 0.06 }).clamp(1., 32.);
                s.appearance.shadow = Some(Shadow { only: false, color: [0., 0., 0., 0.93], offset: (unit * 0.8, unit), size: unit * 0.18, blur: unit * 0.8 });
            }
            continue;
        }
        let kind = Panel::read(e, t);
        // The diffuse pass already lights the outer ramp. Crossfade
        // the estimated radius expansion and edge lift with that pass.
        let light = match kind {
            Some(Panel::Light(_, _, spill, _)) => light * (1. - f32::from(spill) / 255.),
            _ => light,
        };
        if matches!(kind, Some(Panel::End)) {
            if alternate {
                s.enabled = false;
            } else {
                open_ends(e, t, s, height, f64::from(canvas.0), entrance);
                s.transform.position.y += height * (0.09 + 0.004 * open);
                if face.params.contains_key("fc_badge_clock") {
                    s.transform.position.x += height * (0.08 + 0.006 * open);
                    if s.transform.opacity > 0.
                        && let Some(masks) = native_mask::at(e, t, s)
                    {
                        ends.push(outline(s, &xform(&layer_matrix(s)), &masks));
                    }
                }
            }
            continue;
        }
        if !e.params.contains_key("fc_vector_outline") {
            let bounds = bbox_of(&xform(&layer_matrix(s)), layer_local_bounds(s), 0.);
            if !alternate && open > 0. && e.params.contains_key("fc_gradient_radius") {
                backings.push((index, e, None));
            }
            if !alternate && entrance > 0. && register_backing(e, t, s, bounds, height, entrance) {
                continue;
            }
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
            // Rail placement translates the outline. Retain the local
            // samples for possible plates and project once it has moved.
            let possible_plate = (0.22..0.44).contains(&((b - y) / height)) && (0.34..1.25).contains(&((r - x) / height));
            let retain = !alternate && open > 0. && (possible_plate || e.params.contains_key("fc_gradient_radius"));
            if !alternate
                && entrance > 0.
                && (fit_backing(s, [x, y, r, b], height, entrance)
                    || native_mask::clip_bounds(&masks, &xform(&layer_matrix(s)), rect)
                        .is_some_and(|clip| fit_backing(s, clip.map(f64::from), height, entrance)))
            {
                if retain {
                    backings.push((index, e, Some(masks)));
                }
                continue;
            }
            if retain {
                backings.push((index, e, Some(masks)));
            }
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
        place_rails(specs, parts, canvas, alternate, height, clock, value("fc_badge_open").unwrap_or_default());
    }
    if open > 0.
        && let Some(target) = aperture(&ends)
    {
        for (index, e, masks) in backings {
            let s = &mut specs[index];
            if s.transform.opacity <= 0. || !matches!(s.content, LayerContent::Shape(_)) {
                continue;
            }
            let radial = e.params.contains_key("fc_gradient_radius");
            let Some(masks) = masks.or_else(|| native_mask::at(e, t, s)) else {
                continue;
            };
            let m = xform(&layer_matrix(s));
            if radial {
                for mask in masks {
                    if let Some((l, y, r, b)) = mask.path(&m).bounds()
                        && fit_aperture(s, [l, y, r, b], target, open)
                    {
                        break;
                    }
                }
            } else if matches!(Panel::rail(e, t, s, &masks, canvas.0 as usize, canvas.1 as usize, 255), Some(Panel::Plate)) {
                fit_aperture(s, outline(s, &m, &masks), target, open);
            }
        }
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
    if let Some(index) = leading {
        fit_badge_rows(specs, index, alternate, height, (open - 0.5) * 2.);
    }
}

fn reverse_entry(height: f64, clock: f64, duration: f64) -> f64 {
    if duration <= 0. {
        return 0.;
    }
    height * 1.1 * (1. - smooth((clock / duration - 0.33) / 0.56))
}

// The reverse bank descends from above as the plate unfolds.
// The horizontal pan alone can bring its near faces across the lit
// backing before the leading edge has reached the canvas. Complete
// the vertical approach between the start and midpoint of the reveal.
fn reverse_approach(height: f64, clock: f64, duration: f64) -> f64 {
    if duration <= 0. {
        return 0.;
    }
    height * (1. - smooth(clock / duration * 6. - 2.))
}

#[test]
fn reverse_approach_hands_off_to_the_plate_at_the_editable_opening() {
    assert_eq!(reverse_approach(900., 10., 30.), 900.);
    assert_eq!(reverse_approach(900., 12.5, 30.), 450.);
    assert_eq!(reverse_approach(1800., 25., 60.), 900.);
    assert_eq!(reverse_approach(900., 15., 30.), 0.);
    assert_eq!(reverse_approach(900., 30., 30.), 0.);
    assert_eq!(reverse_approach(900., 0., 0.), 0.);
}

#[test]
fn reverse_bank_enters_with_the_opening_control() {
    assert!(reverse_entry(900., 10., 30.) > 600.);
    assert!(reverse_entry(900., 20., 30.) < 350.);
    assert_eq!(reverse_entry(900., 30., 30.), 0.);
    assert_eq!(reverse_entry(900., 10., 0.), 0.);
    assert_eq!(reverse_entry(1800., 20., 60.), 2. * reverse_entry(900., 10., 30.));
}

// A projected face and its cap share x-y along the direction of
// extrusion. Use this axis even when the cap is outside the viewport.
// The high bank enters from the right, opposite the low connected bank.
fn reverse_bank_offset([l, t, r, b]: [f32; 4], height: f64, pan: f64) -> f64 {
    if height <= 0. {
        return 0.;
    }
    let w = f64::from(r - l) / height;
    let h = f64::from(b - t) / height;
    if !(0.03..2.5).contains(&w) || h <= 0. || (w - h).abs() > 0.23 {
        return 0.;
    }
    let axis = f64::from(l + r - t - b) * 0.5 / height;
    if (-0.09..0.37).contains(&axis) && f64::from(t) < height * 0.5 {
        height * 0.66 + pan * 0.54
    } else if (-1.1..-0.09).contains(&axis) && w > 0.1 {
        -pan
    } else {
        0.
    }
}
#[test]
fn reverse_banks_share_offsets_across_a_diagonal_but_not_the_canvas() {
    let shift = |rect| reverse_bank_offset(rect, 900., 600.);
    assert_eq!(shift([0., 0., 1600., 900.]), 0.);
    assert_eq!(shift([100., 70., 180., 150.]), shift([-240., -270., 180., 150.]));
    assert!(shift([100., 70., 180., 150.]) > 600.);
    assert_eq!(shift([-50., 350., 320., 720.]), -600.);
    assert_eq!(shift([900., 20., 1350., 470.]), 0.);
}

// The nearest square can be larger than the assembled blocks while
// entering from below. Its two adjoining faces are still offscreen,
// so seam matching alone leaves it in front of the receding bank.
// Follow the bank along its diagonal until the opening takes over.
fn incoming_cap([l, t, r, b]: [f32; 4], canvas: (u32, u32), clock: f64, duration: f64) -> f64 {
    let h = canvas.1 as f32;
    let side = r - l;
    if duration <= 0.
        || h <= 0.
        || !(0.36..0.66).contains(&(side / h))
        || (side - (b - t)).abs() > 0.08 * side
        || l < 0.
        || l >= t
        || l >= canvas.0 as f32 * 0.5
        || t < h * 0.5
        || t >= h
    {
        return 0.;
    }
    let visible = smooth(f64::from((b / h - 0.8) / 0.2));
    let entering = 1. - smooth((clock / duration - 1. / 3.) * 3.);
    bank_offset(f64::from(h), clock) * visible * entering
}

#[test]
fn entering_near_cap_moves_with_the_bank_only_while_its_sides_are_clipped() {
    let canvas = (1600, 900);
    let cap = [250., 590., 650., 990.];
    let small = [150., 420., 200., 470.];
    assert_eq!(incoming_cap(cap, canvas, 10., 30.), rail_offset(small, canvas, 10.));
    let half = incoming_cap(cap, canvas, 15., 30.);
    assert!(half > 0. && half < bank_offset(900., 15.));
    assert_eq!(incoming_cap(cap, canvas, 15., 30.) / bank_offset(900., 15.), incoming_cap(cap, canvas, 10., 20.) / bank_offset(900., 10.));
    assert_eq!(incoming_cap(cap, canvas, 25., 30.), 0.);
    assert_eq!(incoming_cap(cap, canvas, 0., 0.), 0.);
    for bounds in [small, [100., 100., 500., 500.], [100., 580., 700., 980.], [950., 590., 1350., 990.], [0., 0., 1600., 900.]] {
        assert_eq!(incoming_cap(bounds, canvas, 10., 30.), 0.);
    }
}

fn place_rails(specs: &mut [LayerSpec], parts: Vec<(usize, [f32; 4])>, canvas: (u32, u32), alternate: bool, height: f64, clock: f64, duration: f64) {
    // Determine seam membership in original coordinates so individual
    // cap offsets cannot separate a surface from its attached sides.
    let left: Vec<_> = parts.iter().copied().filter(|(_, rect)| rect[0] < canvas.0 as f32 * 0.5).collect();
    let aligned = align_connected(&left, specs, alternate, height, clock, 1.);
    // The reverse view brings the near bank in from the left as the
    // plate opens. Pan all faces together to preserve their shared seams.
    let pan = reverse_entry(height, clock, duration);
    if alternate {
        let approach = reverse_approach(height, clock, duration);
        // The far bank can also contain an assembled extrusion. Its
        // clipped sides may start on the other side of the canvas centre.
        // Match them by diagonal, excluding the two panning banks and
        // anything already registered to the near cap. Only a confirmed
        // assembly takes the reverse inset instead of the isolated beam
        // extension. Its horizontal motion already comes from the layers.
        let far: Vec<_> =
            parts.iter().copied().filter(|&(id, [l, t, r, b])| !aligned.contains(&id) && f64::from(l + r - t - b) * 0.5 >= 0.37 * height).collect();
        // The far extrusion casts the moving shadow on the wall. Keep
        // its independent entry paths until the key reaches the trim,
        // then ease the shared inset in with the projected shadow.
        let join = shadow_phase(clock, duration);
        let assembled = align_connected(&far, specs, true, height, clock, join);
        for (id, bounds) in parts {
            // Full-canvas paint and the radial backing remain stationary.
            let [l, t, r, b] = bounds.map(f64::from);
            let linked = if assembled.contains(&id) { join } else { 0. };
            if approach > 0. && specs[id].appearance.gradient.as_ref().is_none_or(|g| g.radial.is_none()) {
                let follows = aligned.contains(&id) || ((0.03..2.5).contains(&((r - l) / height)) && b > t && ((r - l) - (b - t)).abs() < 0.25 * height);
                if follows {
                    specs[id].transform.position.y -= approach;
                }
            }
            if aligned.contains(&id) {
                specs[id].transform.position.x -= pan;
                continue;
            }
            if linked == 1. {
                continue;
            }
            let offset = reverse_bank_offset(bounds, height, pan);
            if reverse_cap(bounds, canvas.0 as usize, canvas.1 as usize) {
                // Isolated near caps need the reverse inset before their
                // missing faces are projected. Smaller caps sit farther up
                // the diagonal than the large connected family.
                specs[id].transform.position.x -= height * 0.126 + pan;
                specs[id].transform.position.y -= height * 0.111;
            } else if offset != 0. {
                specs[id].transform.position.x += offset;
            } else if outer_diagonal(bounds, canvas) {
                // Continue along the vertical axis so the end of the beam
                // crosses the light instead of terminating above it.
                let end = f64::from(bounds[3]) / height;
                specs[id].transform.position.y += height * 0.16 * smooth((end - 0.64) / 0.08) * smooth((0.96 - end) / 0.08) * (1. - linked);
            }
        }
    } else {
        // A connected block beyond the reach of the isolated cap motion
        // can straddle the top edge. Include its offscreen cap when
        // matching the visible sides, without moving independent beams.
        let far: Vec<_> = parts
            .iter()
            .copied()
            .filter(|&(_, [l, t, r, b])| l >= canvas.0 as f32 * 0.5 && f64::from(l + r - t - b) * 0.5 > f64::from(canvas.0) * 0.5 + 0.34 * height)
            .collect();
        let join = 1. - reverse_approach(1., clock, duration);
        let assembled = align_connected(&far, specs, false, height, clock, join);
        for (id, bounds) in parts {
            if !aligned.contains(&id) {
                let remaining = if assembled.contains(&id) { 1. - join } else { 1. };
                let shift = remaining * (rail_offset(bounds, canvas, clock) + incoming_cap(bounds, canvas, clock, duration));
                specs[id].transform.position.x += shift;
                specs[id].transform.position.y += shift;
            }
        }
    }
}

#[test]
fn clipped_far_cap_keeps_both_beam_faces_on_the_same_diagonal() {
    let e = filmcraft_project::graphic::new_text_layer("x", filmcraft_geom::Vec2::new(0., 0.), 20.);
    let s = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    let original = s.transform.position;
    let mut layers = vec![s; 4];
    let parts = vec![(0, [1300., -60., 1410., 50.]), (1, [1410., -60., 1740., 380.]), (2, [1300., 50., 1740., 380.]), (3, [1360., 160., 1400., 200.])];
    let independent = rail_offset(parts[3].1, (1600, 900), 45.);
    place_rails(&mut layers, parts, (1600, 900), false, 900., 45., 30.);
    let delta = bank_offset(900., 45.);
    assert!(layers[..3].iter().all(|s| s.transform.position.x == original.x + delta && s.transform.position.y == original.y + delta));
    assert_eq!(layers[3].transform.position.x, original.x + independent);
    assert_eq!(layers[3].transform.position.y, original.y + independent);
}

#[test]
fn far_reverse_bank_shares_the_inset_without_the_near_banks_pan() {
    let e = filmcraft_project::graphic::new_text_layer("x", filmcraft_geom::Vec2::new(0., 0.), 20.);
    let s = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    let original = s.transform.position;
    let parts = vec![(0, [1310., 450., 1440., 580.]), (1, [760., 0., 1440., 450.]), (2, [760., 0., 1310., 580.]), (3, [1100., 130., 1160., 190.])];
    let project = |clock, count| {
        let mut layers = vec![s.clone(); 4];
        place_rails(&mut layers, parts[..count].to_vec(), (1600, 900), true, 900., clock, 30.);
        layers
    };
    let settled = project(30., 4);
    assert!(settled[0].transform.position.x < original.x && settled[0].transform.position.y < original.y);
    assert!(settled[..3].iter().all(|v| v.transform.position == settled[0].transform.position));
    assert_eq!(settled[3].transform.position, original);
    let entering = project(10., 4);
    assert_eq!(entering[0].transform.position, project(10., 2)[0].transform.position);
    assert_eq!(entering[0].transform.position.x, original.x);
    assert_eq!(project(20., 4)[0].transform.position, project(20., 2)[0].transform.position);
    let middle = project(22.5, 4);
    assert!(middle[..3].iter().all(|v| (v.transform.position.x - (original.x + settled[0].transform.position.x) * 0.5).abs() < 1e-8));
    assert_eq!(project(25., 4)[0].transform.position, settled[0].transform.position);
    assert!(entering[0].transform.position.y < settled[0].transform.position.y);
    // One side alone must preserve the isolated beam's extension. The
    // cap falls inside the outer diagonal, so its own Y motion is nonzero.
    let isolated = project(30., 1)[0].transform.position;
    assert_eq!(isolated.x, original.x);
    assert!(isolated.y > original.y);
    assert_eq!(project(30., 2)[0].transform.position, isolated);
}

// A diagonal extrusion has nearly square projected sides. Select
// the outer family by its diagonal axis, not by a particular frame's
// right edge. The displacement is shared by caps and adjoining faces.
fn outer_diagonal([l, t, r, b]: [f32; 4], canvas: (u32, u32)) -> bool {
    let h = canvas.1 as f32;
    let width = r - l;
    let depth = b - t;
    let axis = (l + r - t - b) * 0.5 - canvas.0 as f32 * 0.5;
    h > 0.
        && (0.64..0.96).contains(&(b / h))
        && l > canvas.0 as f32 * 0.35
        && (0.025..1.65).contains(&(width / h))
        && depth > 0.
        && (width - depth).abs() < h * 0.23
        && axis.abs() < h * 0.29
}

#[test]
fn diagonal_axis_follows_a_moving_cap_but_excludes_backdrop() {
    let canvas = (1600, 900);
    assert!(outer_diagonal([860., 50., 1660., 750.], canvas));
    assert!(outer_diagonal([1360., 550., 1460., 650.], canvas));
    assert!(!outer_diagonal([0., 0., 1600., 900.], canvas));
    assert!(!outer_diagonal([900., 100., 1100., 300.], canvas));
    assert!(!outer_diagonal([700., 400., 1500., 650.], canvas));
}

// An edited point-text field can contain a trailing empty paragraph.
// Ignore empty lines when measuring a single visible row.
fn badge_ink(s: &LayerSpec) -> Option<[f64; 4]> {
    let LayerContent::Text(t) = &s.content else { return None };
    if !t.text.ends_with(['\r', '\n']) {
        return super::text_ink_bounds(s);
    }
    let mut copy = s.clone();
    let LayerContent::Text(out) = &mut copy.content else { return None };
    out.text.truncate(t.text.trim_end_matches(['\r', '\n']).len());
    super::text_ink_bounds(&copy)
}

// Two-line panels have a condensed display face or a wider alternate.
// Track the caption before scaling, and retain animated offsets from its
// measured ink center. Do not mutate the underlying control values.
fn fit_badge_rows(specs: &mut [LayerSpec], leading: usize, alternate: bool, height: f64, progress: f64) {
    if height <= 0. || progress <= 0. {
        return;
    }
    // Count overlapping fill and shadow passes as one row. Do not
    // let hidden duplicates or unrelated captions drive the fit.
    let rows: Vec<_> = specs
        .iter()
        .enumerate()
        .filter_map(|(i, s)| {
            if !s.enabled
                || s.transform.opacity <= 0.
                || s.transform.rotation.abs() > 0.001
                || !matches!(&s.content,LayerContent::Text(t) if !t.vertical && !t.text.trim().is_empty())
            {
                return None;
            }
            let rect = badge_ink(s)?;
            let [l, y, r, b] = rect;
            ((b - y) < height * 0.22 && (r - l) < height * 1.3 && (0.25..0.77).contains(&((y + b) * 0.5 / height))).then_some((i, rect))
        })
        .collect();
    let Some(&(_, [l, top, right, bottom])) = rows.iter().filter(|(_, [_, y, _, b])| !alternate || (y + b) * 0.5 > height * 0.47).max_by(|a, b| {
        let size = |&(i, [_, y, _, bottom]): &(usize, [f64; 4])| (bottom - y) * if i == leading { 1.01 } else { 1. };
        size(a).total_cmp(&size(b))
    }) else {
        return;
    };
    let display = bottom - top;
    let Some(&(_, [_, y, _, b])) = rows.iter().find(|&&(_, [x, y, r, b])| {
        let cap = b - y;
        (0.015..0.10).contains(&(cap / height))
            && (0.85..5.).contains(&(display / cap))
            && (x + r - l - right).abs() < 0.35 * height
            && (-0.15..2.5).contains(&((top - b) / cap))
    }) else {
        return;
    };
    let cap = b - y;
    let k = smooth(progress);
    let inset = height * 0.015 * k;
    for (i, [x, y, r, b]) in rows {
        let line = (b - bottom).abs() < 0.25 * display;
        if !line && (b - top).abs() > 2. * cap {
            continue;
        }
        let s = &mut specs[i];

        let (sx, sy, dy) = match (alternate, line) {
            (false, true) => (0.87, 1.15, 0.),
            (false, false) => (1.28, 1.15, -0.15 * cap),
            (true, true) => (1.17, 0.95, 0.64 * cap),
            (true, false) => (1.72, 1., 0.48 * cap),
        };
        let target = ((1. + (sx - 1.) * k) * (r - x)).min(height * 0.69);
        if !line && let LayerContent::Text(t) = &mut s.content {
            let gaps = t.text.chars().count().saturating_sub(1);
            let em = f64::from(t.size) * s.transform.scale.x.abs();
            if gaps > 0 && em > 0. && t.box_width <= 0. {
                t.tracking += ((target - (r - x)) * 1000. / (em * gaps as f64)).clamp(0., 380.) as f32;
            }
        }
        let Some([a, c, d, _]) = badge_ink(s) else { continue };
        let fx = target / (d - a);
        let fy = 1. + (sy - 1.) * k;
        let tr = &mut s.transform;
        tr.position.x = (x + r) * 0.5 + inset + (tr.position.x - (a + d) * 0.5) * fx;
        tr.position.y = y + dy * k + (tr.position.y - c) * fy;
        tr.scale.x *= fx;
        tr.scale.y *= fy;
    }
}

#[test]
fn paired_badge_fits_around_ink_without_changing_source_or_single_lines() {
    let make = |label, y, size| {
        let e = filmcraft_project::graphic::new_text_layer(label, filmcraft_geom::Vec2::new(500., y), size);
        super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap()
    };
    let mut rows = [make("TOP", 392., 60.), make("BASE", 450., 125.)];
    let bounds = |s: &LayerSpec| super::text_ink_bounds(s).unwrap();
    let [a, _, b, y] = bounds(&rows[0]);
    let [l, t, r, _] = bounds(&rows[1]);
    rows[1].transform.position.x += (a + b - l - r) * 0.5;
    rows[1].transform.position.y += y + 20. - t;
    let before = bounds(&rows[1]);
    fit_badge_rows(&mut rows[..1], 0, false, 900., 1.);
    assert_eq!(bounds(&rows[0])[3], y);
    let mut alternate = rows.clone();
    if let LayerContent::Text(t) = &mut alternate[0].content {
        t.text.push('\n');
    }
    fit_badge_rows(&mut alternate, 1, true, 900., 1.);
    assert!(badge_ink(&alternate[0]).unwrap()[3] > y);
    assert!(bounds(&alternate[1])[1] > before[1]);
    fit_badge_rows(&mut rows, 1, false, 900., 1.);
    let after = bounds(&rows[1]);
    assert!(after[2] - after[0] < before[2] - before[0]);
    assert!((after[1] - before[1]).abs() < 0.1 && after[3] > before[3]);
    assert!(bounds(&rows[0])[3] < after[1]);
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
fn residual_shades_follow_swatch_exposure_and_preserve_coverage() {
    use filmcraft_geom::Vec2;
    use filmcraft_project::{Param, graphic::new_shape_layer};
    let base = [0., 0., 0.5, 1.];
    let mut e = new_shape_layer(0, Vec2::new(2., 2.), Vec2::new(4., 4.), vec![]);
    e.params.insert("fc_panel_preview".into(), Param::new(V::Bool(true)));
    e.params.insert("fc_shade_base".into(), Param::new(V::Color(base)));
    let spec = super::eval_layer(&e, Tick::ZERO, (16, 16)).unwrap();
    let mut paint = |replacement, ink| {
        e.params.insert("fc_shade_color".into(), Param::new(V::Color(replacement)));
        let mut raster = LayerRaster { x: 0, y: 0, img: super::Image::filled(1, 1, ink), blend: super::Blend::Normal, encoded_over: false };
        if let Some(panel) = Panel::read(&e, Tick::ZERO) {
            panel.paint(&mut raster, &spec, &xform(&layer_matrix(&spec)), &[]);
        }
        raster.img.get(0, 0)
    };
    let source = premul_linear(base)[2];
    for replacement in [[1., 0.5, 0., 1.], [0.25, 0.1, 0., 1.]] {
        for fraction in [0.25, 0.5, 1.] {
            let ink = [0., 0., source * fraction * 0.5, 0.5];
            let output = paint(replacement, ink);
            let expected = premul_linear(replacement);
            assert_eq!(output[3], 0.5);
            for i in 0..3 {
                assert!((output[i] - expected[i] * fraction * 0.5).abs() < 1e-6);
            }
            assert_eq!(paint(base, ink), ink);
        }
        for ink in [[0.; 4], [0.1, 0.1, 0.1, 0.5], [0., 0., 0.5, 0.5]] {
            assert_eq!(paint(replacement, ink), ink);
        }
    }
    let clipped = paint([1., 0.5, 0., 1.], [0., 0., 0.15, 0.5]);
    assert_eq!(clipped[3], 0.5);
    assert!((clipped[0] - 0.5).abs() < 1e-6 && (clipped[1] - source * 0.5).abs() < 1e-6);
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
fn compact_plate_and_caps_return_to_native_geometry() {
    let e = filmcraft_project::graphic::new_text_layer("test", filmcraft_geom::Vec2::new(800., 400.), 60.);
    let mut s = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    let original = s.transform.position;
    let rect = [600., 180., 1050., 540.];
    assert!(!early_plate(&mut s, rect, 900., 0.));
    spread_ends(&mut s, rect.map(|v| v as f32), 900., 1600., 0.);
    assert_eq!(s.transform.position, original);
    assert!(early_plate(&mut s, rect, 900., 1.));
    assert!(s.transform.position.y > original.y);
    assert!(s.transform.scale.x > 1.);
    assert!(!early_plate(&mut s, [0., 0., 1600., 900.], 900., 1.));
    let mut backing = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    assert!(fit_backing(&mut backing, [600., 160., 1100., 570.], 900., 1.));
    assert!((backing.transform.scale.y * 410. - 342.).abs() < 0.01);
    assert!(!fit_backing(&mut backing, [0., 0., 1600., 900.], 900., 1.));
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
    assert_eq!(offset([1336., 121., 1381., 166.]), cap);
    assert!(cap > 0.);
    assert_eq!(cap, offset([1190., 350., 1570., 820.]));
    assert_eq!(offset([0., 0., 1600., 900.]), 0.);
    assert_eq!(offset([350., 320., 1250., 580.]), 0.);
}

#[test]
fn edited_warm_cap_keeps_projected_faces() {
    let mut r = LayerRaster { x: 10, y: 20, img: super::Image::new(4, 4), blend: super::Blend::Normal, encoded_over: false };
    for pixel in r.img.px.as_chunks_mut::<4>().0 {
        *pixel = [0.5, 0.1, 0., 0.5];
    }
    let bounds = [10., 20., 4., 4.];
    let cap = rail_cap(&r, bounds);
    extrude(&mut r, bounds, Some(255), cap);
    let face = r.img.get(4, 3);
    assert_eq!(face[3], 0.5);
    assert!(face[0] > face[1] && face[2] == 0.);
}
#[test]
fn projected_faces_touch_and_keep_the_cap_color() {
    let mut r = LayerRaster { x: 10, y: 20, img: super::Image::new(4, 4), blend: super::Blend::Normal, encoded_over: false };
    for pixel in r.img.px.as_chunks_mut::<4>().0 {
        *pixel = [0.2, 0.3, 0.5, 1.];
    }
    let bounds = [10., 20., 4., 4.];
    let cap = rail_cap(&r, bounds);
    extrude(&mut r, bounds, Some(255), cap);
    let at = |x: usize, y: usize| r.img.px.as_chunks::<4>().0[y * r.img.w + x];
    assert_eq!(at(3, 3), [0.2, 0.3, 0.5, 1.]);
    assert_eq!(at(4, 3)[3], 1.);
    assert_eq!(at(3, 4)[3], 1.);
    assert!(at(4, 3)[2] > at(3, 4)[2]);
    assert_eq!(at(10, 2)[3], 0.);
}

#[test]
fn reverse_extrusion_keeps_cap_and_exits_at_the_left_edge() {
    let color = [0.6, 0.12, 0.04, 0.75];
    let mut r = LayerRaster { x: 50, y: 70, img: super::Image::filled(5, 5, color), blend: super::Blend::Normal, encoded_over: false };
    assert!(reverse_cap([50., 70., 55., 75.], 180, 100));
    assert!(!reverse_cap([50., 20., 55., 25.], 180, 100));
    reverse_rail(&mut r, [50., 70., 5., 5.]);
    let at = |x: usize, y: usize| r.img.px.as_chunks::<4>().0[(y - r.y as usize) * r.img.w + x - r.x as usize];
    assert_eq!(at(52, 72), color);
    assert_eq!(at(0, 20)[3], color[3]);
    assert!(at(22, 40)[0] > at(18, 40)[0]);
    assert_eq!(at(14, 40)[3], 0.);
    assert_eq!(at(26, 40)[3], 0.);
}

#[test]
fn compound_diagonal_moves_with_cap_and_leaves_adjacent_shapes_alone() {
    let e = filmcraft_project::graphic::new_text_layer("x", filmcraft_geom::Vec2::new(0., 0.), 20.);
    let spec = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    let original = spec.transform.position;
    let mut layers = vec![spec; 3];
    let parts = [(0, [150., 370., 430., 650.]), (1, [151., 372., 800., 1020.]), (2, [150., 370., 950., 470.])];
    assert_eq!(align_connected(&parts, &mut layers, false, 900., 50., 1.), [0, 1]);
    assert_eq!(layers[0].transform.position, layers[1].transform.position);
    assert_eq!(layers[2].transform.position, original);
}

#[test]
fn distant_cap_can_still_cast_a_visible_diagonal() {
    assert!(projected_visible([-650., -650., -512., -512.], 1920, 1080));
    assert!(!projected_visible([-650., 800., -512., 938.], 1920, 1080));
    assert!(!projected_visible([10., 1090., 60., 1140.], 1920, 1080));
}

#[test]
fn clipped_reverse_faces_and_duplicate_paints_keep_their_seams() {
    let e = filmcraft_project::graphic::new_text_layer("x", filmcraft_geom::Vec2::new(0., 0.), 20.);
    let spec = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    let original = spec.transform.position;
    let mut layers = vec![spec; 6];
    let parts = [
        (0, [120., 710., 220., 810.]),
        (1, [0., 300., 220., 710.]),
        (2, [0., 300., 120., 810.]),
        (3, [0., 300., 120., 810.]),
        (4, [120., 710., 220., 810.]),
        (5, [30., 150., 120., 810.]),
    ];
    let moved = align_connected(&parts, &mut layers, true, 900., 50., 1.);
    assert_eq!(moved.len(), 5);
    assert!(layers[0].transform.position.x < original.x && layers[0].transform.position.y < original.y);
    assert!(layers[..5].iter().all(|s| s.transform.position == layers[0].transform.position));
    assert_eq!(layers[5].transform.position, original);
}

#[test]
fn connected_sides_move_only_as_a_complete_set() {
    let e = filmcraft_project::graphic::new_text_layer("x", filmcraft_geom::Vec2::new(0., 0.), 20.);
    let s = super::eval_layer(&e, Tick::ZERO, (1600, 900)).unwrap();
    let mut layers = vec![s; 3];
    let original = layers[0].transform.position;
    let parts = [(0, [100., 300., 300., 500.]), (1, [300., 300., 700., 900.]), (2, [100., 500., 700., 900.])];
    align_connected(&parts[..2], &mut layers, false, 900., 50., 1.);
    assert!(layers.iter().all(|l| l.transform.position == original));
    align_connected(&parts, &mut layers, false, 900., 50., 1.);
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

#[test]
fn a_cropped_side_needs_a_continuous_diagonal() {
    let mut r = LayerRaster { x: 0, y: 45, img: super::Image::new(100, 30), blend: super::Blend::Normal, encoded_over: false };
    let paint = [0.4, 0.6, 0.9, 1.];
    for y in 0..30 {
        r.img.px.as_chunks_mut::<4>().0[y * 100..=y * 100 + 29 + y].fill(paint);
    }
    assert_eq!(projected_edge(&r, true, 100.), Some((-16, paint)));
    r.img.px.as_chunks_mut::<4>().0[300..400].fill([0.; 4]);
    assert_eq!(projected_edge(&r, true, 100.), None);
}

#[test]
fn projected_face_tracks_a_moving_edge_and_preserves_the_source() {
    let paint = [0.4, 0.6, 0.9, 1.];
    let make = |drift: i32, diagonal: bool| {
        let mut r = LayerRaster { x: 0, y: 0, img: super::Image::new(100, 60), blend: super::Blend::Normal, encoded_over: false };
        for y in 20..60 {
            let right = if diagonal { y - 16 + drift } else { 20 };
            for x in 0..=right {
                r.img.px.as_chunks_mut::<4>().0[(y * 100 + x) as usize] = paint;
            }
        }
        return_face(&mut r, 180, 100);
        r
    };
    let sample = |r: &LayerRaster, x: usize| r.img.px.as_chunks::<4>().0[34 * r.img.w + x];
    let first = make(0, true);
    assert_eq!(sample(&first, 18), paint);
    assert_eq!(sample(&first, 37), [0.; 4]);
    assert_eq!(sample(&make(3, true), 37)[3], 1.);
    assert_eq!(sample(&make(0, false), 27), [0.; 4]);
}
