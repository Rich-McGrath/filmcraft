//! Low grazing light for the optional paired panel preview.
use super::super::{Affine, apply, invert_xform, xform};
use super::{EffectInstance, LayerRaster, Tick, active};

#[derive(Clone, Copy, Hash)]
pub(in crate::graphic_clip) struct Sweep {
    inverse: [u32; 6],
    canvas: (u32, u32),
    edge: u16,
    light: u16,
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
        Some(Self { inverse: invert_xform(&xform(m))?.map(f32::to_bits), canvas, edge: (edge * 2048.).round() as u16, light })
    }

    pub(in crate::graphic_clip) fn paint(self, r: &mut LayerRaster) {
        let m = self.inverse.map(f32::from_bits);
        let edge = f32::from(self.edge) / 2048.;
        let gain = f32::from(self.light) / 100.;
        let (w, h) = (self.canvas.0 as f32, self.canvas.1 as f32);
        for (j, row) in r.img.px.chunks_exact_mut(r.img.w * 4).enumerate() {
            let y = r.y as f32 + j as f32 + 0.5;
            let start = apply(&m, r.x as f32 + 0.5, y);
            let end = apply(&m, (r.x as f32 + r.img.w as f32) - 0.5, y);
            if start.1.max(end.1) < h * (edge - 0.16) || start.0.max(end.0) < 0.4 * w {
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
                graze(p, u, dy, gain);
            }
        }
    }
}

// The angled faces catch a bright rim. Above it lies a narrow shadow.
// Retain the swatch hue and the original premultiplied coverage.
fn graze(p: &mut [f32; 4], u: f32, dy: f32, gain: f32) {
    let a = p[3];
    if a <= 0. {
        return;
    }
    let side = ((u - 0.4) * 2.4).clamp(0., 1.);
    let fade = side * side * (3. - 2. * side) * gain;
    let lit = ((dy + 0.002) * 250.).clamp(0., 1.);
    // Shadow the backing but preserve highlights on broad pale faces.
    // A compact penumbra avoids a dark stripe across the entire bevel.
    let pale = (p[0].min(p[1]).min(p[2]) * 3. / a).clamp(0., 1.);
    // Distinguish saturated foreground accents from the amber backing.
    // A beam crossing the lower strip catches the light on its face too.
    let accent = ((p[0] - 5. * p[1].max(p[2])) * 3. / a).clamp(0., 1.);
    let warm = ((p[0] - p[2]) * 5. / a).clamp(0., 1.);
    let distance = dy.min(0.) / (0.09 + 0.07 * warm);
    let shadow = 1. - (fade * 0.94).min(0.96) * (1. - pale.max(accent)) * (1. - lit) * (1. - distance * distance).clamp(0., 1.);
    let bounce = lit * fade / (1. + dy.max(0.) * 7.).powi(2);
    let cool = ((p[2] - p[0]) * 6. / a).clamp(0., 1.);
    let tint = [0.02 * cool + 0.43 * warm + 0.25 * accent, 0.24 * cool + 0.44 * warm, 0.56 * cool + 0.45 * warm];
    for (v, reflection) in p[..3].iter_mut().zip(tint) {
        *v = (*v * shadow + a * reflection * bounce).min(a);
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
    e.params.insert("fc_badge_clock".into(), Param::new(V::Float(50.)));
    assert!(read(&e).unwrap().edge < early.edge);
    e.params.insert("fc_badge_light".into(), Param::new(V::Float(0.)));
    assert!(read(&e).is_none());
    e.params.insert("fc_badge_light".into(), Param::new(V::Float(100.)));
    e.params.insert("fc_panel_preview".into(), Param::new(V::Bool(false)));
    assert!(read(&e).is_none());
}
