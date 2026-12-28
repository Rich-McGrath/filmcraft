//! Low grazing light for the optional paired panel preview.
use super::super::{Affine, apply, invert_xform, xform};
use super::{EffectInstance, LayerRaster, Tick, active};

pub(super) const COOL_REFLECTION: [f32; 3] = [0.02, 0.24, 0.56];
const COOL_PENUMBRA: f32 = 0.09;
const RIM_SLOPE: f32 = 250.;

#[derive(Clone, Copy, Hash)]
pub(in crate::graphic_clip) struct Sweep {
    inverse: [u32; 6],
    canvas: (u32, u32),
    edge: u16,
    light: u16,
    spread: u8,
}

impl Sweep {
    pub(in crate::graphic_clip) fn read(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), m: &Affine) -> Option<Self> {
        if canvas.0 == 0 || canvas.1 == 0 {
            return None;
        }
        let face = effects.iter().find(|e| e.params.contains_key("fc_badge_face") && active(e, t))?;
        let sample = |key: &str| face.params.get(key)?.value_at(t).as_f64().filter(|v| v.is_finite());
        let light = sample("fc_badge_light")?.clamp(0., 150.) as u16;
        if light == 0 {
            return None;
        }
        let phase = sample("fc_badge_clock")?;
        let duration = sample("fc_badge_open")?;
        let edge = if duration > 0. { 0.845 + 0.18 * (1. - super::smooth(phase / duration)).powi(3) } else { 0.845 };
        let spread = (255. * super::light_phase(phase, duration)).round() as u8;
        Some(Self { inverse: invert_xform(&xform(m))?.map(f32::to_bits), canvas, edge: (edge * 2048.).round() as u16, light, spread })
    }

    pub(in crate::graphic_clip) fn paint(self, r: &mut LayerRaster) {
        self.paint_rows(r, true);
    }

    fn paint_rows(self, r: &mut LayerRaster, reuse: bool) {
        let m = self.inverse.map(f32::from_bits);
        let edge = f32::from(self.edge) / 2048.;
        let gain = f32::from(self.light) / 100.;
        let spread = reflection_spread(edge, f32::from(self.spread) / 255.);
        let (w, h) = (self.canvas.0 as f32, self.canvas.1 as f32);
        if r.img.w == 0 {
            return;
        }
        let aligned = reuse && m[1] == 0. && m[2] == 0. && r.img.w <= 65536;
        let mut strip = None;
        for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
            let y = r.y as f32 + j as f32 + 0.5;
            let start = apply(&m, r.x as f32 + 0.5, y);
            let end = apply(&m, (r.x as f32 + r.img.w as f32) - 0.5, y);
            if start.1.max(end.1) < h * (edge - 0.16) || start.0.max(end.0) < 0.4 * w {
                continue;
            }
            // A straight sweep has constant height across each row and
            // the same clipped columns on every row. Keep the original
            // sample positions, including for reversed and scaled views.
            if aligned {
                let dy = start.1 / h - edge;
                if dy < -0.16 || start.1 > h {
                    continue;
                }
                let (first, weights) = strip.get_or_insert_with(|| {
                    let at = |i: usize| apply(&m, r.x as f32 + i as f32 + 0.5, y).0 / w;
                    let first = (0..r.img.w).find(|&i| (0.4..=1.).contains(&at(i))).unwrap_or(r.img.w);
                    let weights = (first..r.img.w).map(at).take_while(|u| (0.4..=1.).contains(u)).map(|u| falloff(u, gain)).collect::<Vec<_>>();
                    (first, weights)
                });
                for (p, &light) in row.as_chunks_mut::<4>().0[*first..].iter_mut().zip(weights.iter()) {
                    if p[3] > 0. {
                        shade(p, dy, light, spread);
                    }
                }
                continue;
            }
            for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if p[3] <= 0. {
                    continue;
                }
                let (x, v) = apply(&m, r.x as f32 + i as f32 + 0.5, y);
                let u = x / w;
                let dy = v / h - edge;
                if !(0.4..=1.).contains(&u) || dy < -0.16 || v > h {
                    continue;
                }
                shade(p, dy, falloff(u, gain), spread);
            }
        }
    }
}

// The angled faces catch a bright rim. Above it lies a narrow shadow.
// Retain the swatch hue and the original premultiplied coverage.
#[cfg(test)]
fn graze(p: &mut [f32; 4], u: f32, dy: f32, gain: f32) {
    shade(p, dy, falloff(u, gain), [1.; 2]);
}

// The cool floor also receives a local reflection as the moving rim
// clears the bottom edge. Once half the penumbra is exposed, soften
// that handoff across the width of the rim and its reflection. The
// warm coating continues to follow the overhead key alone.
fn reflection_spread(edge: f32, key: f32) -> [f32; 2] {
    let exposed = 1. - edge - COOL_PENUMBRA * 0.5;
    let floor = super::smooth(f64::from(exposed * RIM_SLOPE * 0.5)) as f32;
    [key, key.max(floor)]
}

fn falloff(u: f32, gain: f32) -> [f32; 2] {
    let side = ((u - 0.4) * 2.4).clamp(0., 1.);
    let grazing = side * side * (3. - 2. * side);
    // Approximate the change in angle across the bevel with the
    // existing sweep. A clear coat reflects about 4% at normal
    // incidence and approaches a mirror at grazing incidence.
    [grazing * gain, 0.04 + 0.96 * grazing.powi(5)]
}

fn shade(p: &mut [f32; 4], dy: f32, [fade, gloss]: [f32; 2], spread: [f32; 2]) {
    let a = p[3];
    if a <= 0. {
        return;
    }
    let lit = ((dy + 0.002) * RIM_SLOPE).clamp(0., 1.);
    // Shadow the backing but preserve highlights on broad pale faces.
    // A compact penumbra avoids a dark stripe across the entire bevel.
    let pale = (p[0].min(p[1]).min(p[2]) * 3. / a).clamp(0., 1.);
    // Distinguish saturated foreground accents from the amber backing.
    // A beam crossing the lower strip catches the light on its face too.
    let accent = ((p[0] - 5. * p[1].max(p[2])) * 3. / a).clamp(0., 1.);
    let warm = ((p[0] - p[2]) * 5. / a).clamp(0., 1.);
    let distance = dy.min(0.) / (COOL_PENUMBRA + 0.07 * warm);
    let shadow = 1. - (fade * 0.94).min(0.96) * (1. - pale.max(accent)) * (1. - lit) * (1. - distance * distance).clamp(0., 1.);
    if lit == 0. {
        for c in &mut p[..3] {
            *c = (*c * shadow).min(a);
        }
        return;
    }
    // Diffuse light travels across the surface at a fixed height, so
    // its squared distance is the sum of squares. Keep the sharp rim
    // for the coat. Pigment reflects the broader light most strongly
    // in its dominant channel. Only the coat supplies the opposite hue.
    let d = dy.max(0.) * 7.;
    let rim = lit * fade / (1. + d).powi(2);
    // The narrow coated rim is visible first. Broaden the diffuse
    // reflection as the same moving key descends onto the trim.
    let wide = lit * fade / (1. + d * d);
    let spread = spread[usize::from(p[2] > p[0])];
    let diffuse = if spread == 1. { wide } else { rim + (wide - rim) * spread };
    let sheen = rim * gloss;
    let green = rim + (diffuse - rim) * (p[1] / p[0].max(p[2]).max(f32::EPSILON)).clamp(0., 1.);
    let cool = ((p[2] - p[0]) * 6. / a).clamp(0., 1.);
    let [r, g, b] = COOL_REFLECTION;
    let tint = [r * cool * sheen + 0.43 * warm * diffuse + 0.25 * accent * rim, (g * cool + 0.44 * warm) * green, b * cool * diffuse + 0.45 * warm * sheen];
    for (v, reflection) in p[..3].iter_mut().zip(tint) {
        *v = (*v * shadow + a * reflection).min(a);
    }
}

#[test]
fn floor_bounce_follows_the_visible_rim_without_retiming_warm_paint() {
    let before = reflection_spread(1., 0.);
    let partial = reflection_spread(1. - COOL_PENUMBRA * 0.5 - 1. / RIM_SLOPE, 0.);
    let after = reflection_spread(1. - COOL_PENUMBRA, 0.);
    assert_eq!(before, [0.; 2]);
    assert_eq!(after, [0., 1.]);
    assert!((partial[1] - 0.5).abs() < 1e-4);
    assert_eq!(reflection_spread(1., 1.), [1.; 2]);
    let sample = |mut p, spread| {
        shade(&mut p, 0.04, falloff(0.9, 1.), spread);
        p
    };
    let warm = [0.35, 0.15, 0.02, 1.];
    let cool = [0.02, 0.15, 0.35, 1.];
    assert_eq!(sample(warm, before), sample(warm, after));
    assert!(sample(cool, before)[2] < sample(cool, partial)[2]);
    assert!(sample(cool, partial)[2] < sample(cool, after)[2]);
}

#[test]
fn the_rim_precedes_the_wide_reflection() {
    let sample = |spread| {
        let mut p = [0.02, 0.1, 0.25, 0.5];
        shade(&mut p, 0.12, falloff(0.8, 1.), [spread; 2]);
        p
    };
    let narrow = sample(0.);
    let wide = sample(1.);
    assert!(narrow[2] > 0.25 && narrow[2] < sample(0.5)[2] && sample(0.5)[2] < wide[2]);
    assert_eq!(narrow[0], wide[0]);
    assert_eq!(narrow[3], wide[3]);
}

#[test]
fn diffuse_reflection_outlasts_the_rim_and_tracks_the_paint() {
    let sample = |ink: [f32; 4], u, dy, gain| {
        let mut p = ink;
        graze(&mut p, u, dy, gain);
        assert_eq!(p[3], ink[3]);
        assert!(p[..3].iter().all(|v| (0.0..=ink[3]).contains(v)));
        p
    };
    for (ink, dominant, opposite) in [([0.02, 0.1, 0.3, 1.], 2, 0), ([0.3, 0.1, 0.02, 1.], 0, 2)] {
        let near = sample(ink, 0.9, 0.005, 1.);
        let far = sample(ink, 0.9, 0.12, 1.);
        let across = sample(ink, 0.6, 0.005, 1.);
        let fraction = |p: [f32; 4], i: usize| (p[i] - ink[i]) / (near[i] - ink[i]);
        assert!(fraction(far, dominant) > fraction(far, opposite));
        assert!(fraction(across, opposite) < fraction(across, dominant));
        assert_eq!(sample(ink, 0.6, 0.12, 0.), ink);
        assert_eq!(sample(ink.map(|c| c * 0.5), 0.9, 0.12, 1.), far.map(|c| c * 0.5));
    }
}

#[test]
fn axis_aligned_sweep_matches_transformed_samples_bitwise() {
    use super::super::{Blend, Image};
    let mut img = Image::new(221, 90);
    for (i, p) in img.px.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *p = [[0.; 4], [0.35, 0.11, 0.02, 0.4], [0.03, 0.1, 0.5, 0.8]][i % 3];
    }
    for m in [[1_f32, 0., 0., 1., 0., 0.], [-0.7, 0., 0., 0.9, 141.25, 3.], [1.2, 0., 0., -1., -8., 80.]] {
        let sweep = Sweep { inverse: m.map(f32::to_bits), canvas: (184, 72), edge: 1731, light: 119, spread: 137 };
        let paint = |reuse| {
            let mut r = LayerRaster { x: -9, y: -2, img: img.clone(), blend: Blend::Normal, encoded_over: false };
            sweep.paint_rows(&mut r, reuse);
            r.img
        };
        let expected = paint(false);
        assert_ne!(expected, img);
        assert!(expected.px.iter().zip(paint(true).px).all(|(a, b)| a.to_bits() == b.to_bits()));
    }
}

#[test]
fn reflection_respects_alpha_swatch_and_direction() {
    let source = [0.02, 0.09, 0.24, 0.5];
    let sample = |u, dy, gain| {
        let mut p = source;
        graze(&mut p, u, dy, gain);
        p
    };
    assert_eq!(sample(0.2, 0.01, 1.), source);
    assert_eq!(sample(0.9, 0.01, 0.), source);
    assert!(sample(0.9, -0.01, 1.)[2] < source[2]);
    let rim = sample(0.9, 0.01, 1.);
    assert!(rim[2] > sample(0.9, 0.12, 1.)[2]);
    assert!(rim[0] < rim[1] && rim[1] < rim[2] && rim[2] <= rim[3]);
    assert_eq!(rim[3], source[3]);
    let mut pale = [0.5, 0.65, 0.9, 1.];
    let original = pale;
    graze(&mut pale, 0.9, -0.01, 1.);
    assert_eq!(pale, original);
    let mut accent = [0.48, 0.018, 0.01, 1.];
    let original = accent;
    graze(&mut accent, 0.9, -0.025, 1.);
    assert_eq!(accent, original);
    let mut gold = [0.55, 0.3, 0.01, 1.];
    let mut upper = gold;
    graze(&mut upper, 0.9, -0.10, 1.);
    assert!(upper[0] < gold[0]);
    assert_eq!(sample(0.9, -0.10, 1.), source);
    graze(&mut gold, 0.9, -0.025, 1.);
    assert!(gold[0] < 0.15);
    let mut clear = [0.; 4];
    graze(&mut clear, 0.8, 0.01, 1.);
    assert_eq!(clear, [0.; 4]);
}

#[test]
fn sweep_moves_with_opening_and_respects_light_switch() {
    use filmcraft_project::{Param, ParamValue as V};
    let mut e = filmcraft_project::graphic::new_text_layer("x", filmcraft_geom::Vec2::new(10., 10.), 24.);
    for k in ["fc_badge_face", "fc_panel_preview"] {
        e.params.insert(k.into(), Param::new(V::Bool(true)));
    }
    for (key, v) in [("fc_badge_clock", 10.), ("fc_badge_open", 30.), ("fc_badge_light", 100.)] {
        e.params.insert(key.into(), Param::new(V::Float(v)));
    }
    let read = |e: &EffectInstance| Sweep::read(std::slice::from_ref(e), Tick::ZERO, (640, 360), &Affine::IDENTITY);
    let early = read(&e).unwrap();
    assert_eq!(early.spread, 0);
    e.params.insert("fc_badge_clock".into(), Param::new(V::Float(15.)));
    let middle = read(&e).unwrap();
    assert!((1..255).contains(&middle.spread));
    e.params.insert("fc_badge_clock".into(), Param::new(V::Float(50.)));
    assert!(read(&e).unwrap().edge < early.edge);
    assert_eq!(read(&e).unwrap().spread, 255);
    e.params.insert("fc_badge_light".into(), Param::new(V::Float(0.)));
    assert!(read(&e).is_none());
    e.params.insert("fc_badge_light".into(), Param::new(V::Float(100.)));
    e.params.insert("fc_panel_preview".into(), Param::new(V::Bool(false)));
    assert!(read(&e).is_none());
}
