//! Optional preview for paired switchable outline families.
use super::{EffectInstance, LayerContent, LayerRaster, LayerSpec, Tick, Xform, bbox_of, layer_local_bounds, layer_matrix, native_mask, premul_linear, xform};
use filmcraft_project::{
    ParamValue as V,
    graphic::{Shadow, is_layer},
};

#[derive(Clone, Copy, Hash)]
pub(super) enum Panel {
    Face,
    End,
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
        if e.params.contains_key("fc_badge_face") {
            Some(Self::Face)
        } else if e.params.contains_key("fc_badge_end") {
            Some(Self::End)
        } else {
            None
        }
    }
    pub(super) fn paint(self, r: &mut LayerRaster, spec: &LayerSpec, m: &Xform, masks: &[native_mask::Sample]) {
        let [x, y, right, b] = outline(spec, m, masks);
        let (w, h) = (right - x, b - y);
        if w < 1. || h < 1. {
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
    }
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
        return;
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
    for (e, s) in layers().zip(specs) {
        if !s.enabled || !active(e, t) {
            continue;
        }
        if let LayerContent::Text(text) = &s.content {
            if alternate {
                s.transform.opacity *= smooth((open - 0.52) / 0.43) as f32;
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
            } else if !e.params.contains_key("fc_fill_link") && !e.params.contains_key("fc_mid_link") {
                backdrop(s, colors, light);
            }
        }
    }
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
