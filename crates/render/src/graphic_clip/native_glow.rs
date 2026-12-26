//! Bounded approximation of a thresholded glow on a masked graphic.
//! Composite the halo in linear space, preserving the recorded source order.
use super::{EffectInstance, Mask, Tick, mask, premul_linear};

#[derive(Clone, Copy, Debug)]
pub(super) struct Glow {
    bright: [f32; 4],
    dim: [f32; 4],
    original: bool,
    additive: bool,
    alpha_only: bool,
    radius: f32,
    gain: f32,
    cutoff: f32,
}

impl Glow {
    pub(super) fn read(e: &EffectInstance, t: Tick) -> Option<Self> {
        if matches!(e.params.get("fc_source_glow").map(|v| v.value_at(t)), Some(filmcraft_project::ParamValue::Bool(false))) {
            return None;
        }
        let color = |name: &str| e.params.get(name)?.value_at(t).as_color().filter(|v| v.iter().all(|x| (0.0..=1.0).contains(x)));
        let scalar = |name: &str, limit: f64| e.params.get(name)?.value_at(t).as_f64().filter(|x| (0.0..=limit).contains(x)).map(|x| x as f32);
        // A single stored endpoint denotes Original Colors. Follow the live
        // fill (including edits and keys) instead of freezing its import value.
        let saved = color("fc_glow_a")?;
        let (bright, dim, original) = if let Some(b) = color("fc_glow_b") {
            (saved, b, false)
        } else {
            let fill = color("fill_color").unwrap_or(saved);
            (fill, fill, true)
        };
        let radius = scalar("fc_glow_radius", 4096.)?;
        let gain = scalar("fc_glow_gain", 100.)?;
        // The stored brightness threshold is in the display domain. The
        // masked raster already contains premultiplied linear pixels.
        let flag = |name: &str| matches!(e.params.get(name).map(|p| p.value_at(t)), Some(filmcraft_project::ParamValue::Bool(true)));
        let alpha_only = flag("fc_glow_alpha");
        let additive = flag("fc_glow_add");
        let threshold = scalar("fc_glow_threshold", 1.)?;
        let cutoff = if alpha_only { threshold } else { filmcraft_color::srgb_to_linear(threshold) };
        (radius > 0. && gain > 0.).then_some(Self { bright, dim, original, radius, gain, cutoff, additive, alpha_only })
    }

    pub(super) fn spread(self, scale: f32) -> f32 {
        (self.radius * scale).min(512.)
    }

    pub(super) fn paint(self, px: &mut [f32], w: usize, h: usize, scale: f32) {
        let mut emission = Mask::new(w, h);
        let mut source = None;
        let mut varied = false;
        for (v, p) in emission.a.iter_mut().zip(px.as_chunks::<4>().0) {
            let lum = p[0] * 0.2126 + p[1] * 0.7152 + p[2] * 0.0722;
            let emit = if self.alpha_only { p[3] >= self.cutoff } else { lum >= p[3] * self.cutoff };
            if emit && p[3] > 0. {
                *v = p[3];
                // Compare premultiplied values so antialiasing on a flat
                // fill does not trigger three extra color blurs.
                let base = source.get_or_insert(*p);
                if self.original && !varied {
                    varied = (0..3).any(|i| (base[i] * p[3] - p[i] * base[3]).abs() > 1e-5 * p[3] * base[3]);
                }
            }
        }
        let Some(base) = source else { return };
        let sigma = self.spread(scale) / 3.;
        let halo = mask::blur(&emission, sigma);
        if varied {
            // Original Colors uses the local emitting stroke, glyph or
            // gradient. Normalize by blurred coverage before applying the
            // gain cap. Process one channel at a time to bound scratch use.
            let mut channel = Mask::new(w, h);
            for i in 0..3 {
                for ((v, p), &a) in channel.a.iter_mut().zip(px.as_chunks::<4>().0).zip(&emission.a) {
                    *v = if a > 0. { p[i] } else { 0. };
                }
                let color = mask::blur(&channel, sigma);
                for ((p, &v), c) in px.as_chunks_mut::<4>().0.iter_mut().zip(&halo.a).zip(color.a) {
                    if v > 0. {
                        let f = (v * self.gain).min(1.);
                        let ink = f * (c / v).clamp(0., 1.);
                        p[i] = self.combine(p[i], p[3], ink, f);
                    }
                }
            }
            for (p, v) in px.as_chunks_mut::<4>().0.iter_mut().zip(halo.a) {
                p[3] += (1. - p[3]) * (v * self.gain).clamp(0., 1.);
            }
            return;
        }
        let (a, b) = if self.original {
            // Source opacity is already in the emission mask.
            let color = base.map(|c| (c / base[3]).clamp(0., 1.));
            (color, color)
        } else {
            (premul_linear(self.bright), premul_linear(self.dim))
        };
        for (p, v) in px.as_chunks_mut::<4>().0.iter_mut().zip(halo.a) {
            let f = (v * self.gain).clamp(0., 1.);
            let halo_alpha = f * (b[3] + (a[3] - b[3]) * f);
            for k in 0..3 {
                let ink = f * (b[k] + (a[k] - b[k]) * f);
                p[k] = self.combine(p[k], p[3], ink, halo_alpha);
            }
            p[3] += (1. - p[3]) * halo_alpha;
        }
    }

    fn combine(self, source: f32, a: f32, ink: f32, b: f32) -> f32 {
        if !self.additive {
            return source + (1. - a) * ink;
        }
        // Only the overlapping region uses clamped addition. Outside it,
        // preserve the original and halo contributions at their own alpha.
        source * (1. - b) + ink * (1. - a) + (b * source + a * ink).min(a * b)
    }
}

#[test]
fn halo_uses_visible_luminance_and_preserves_opaque_source() {
    let mut px = vec![0.; 9 * 9 * 4];
    px[160..164].fill(1.);
    let glow = Glow { bright: [1., 0., 0., 1.], dim: [1., 0., 0., 1.], original: false, additive: false, alpha_only: false, radius: 4., gain: 1., cutoff: 0.5 };
    glow.paint(&mut px, 9, 9, 1.);
    assert_eq!(&px[160..164], &[1.; 4]);
    assert!(px[164] > 0. && px[165] == 0. && px[164] == px[167]);
    px.fill(0.);
    px[163] = 1.;
    glow.paint(&mut px, 9, 9, 1.);
    assert_eq!(px[167], 0.);
}

#[test]
fn original_colors_preserve_local_hues_and_apply_opacity_once() {
    let g = Glow { bright: [1.; 4], dim: [1.; 4], original: true, additive: false, alpha_only: false, radius: 3., gain: 2., cutoff: 0. };
    let mut px = vec![0.; 31 * 11 * 4];
    let red = 4 * (5 * 31 + 5);
    let blue = 4 * (5 * 31 + 25);
    px[red..red + 4].copy_from_slice(&[0.5, 0., 0., 0.5]);
    let mut flat = px.clone();
    g.paint(&mut flat, 31, 11, 1.);
    px[blue..blue + 4].copy_from_slice(&[0., 0., 1., 1.]);
    g.paint(&mut px, 31, 11, 1.);
    assert!(px[red + 4] > 0. && px[blue + 6] > 0.);
    assert_eq!(px[red + 4], flat[red + 4]);
    assert_eq!(px[red + 4], px[red + 7]);
    assert!(px[red + 6].abs() < f32::EPSILON);
    assert!(px[blue + 4].abs() < f32::EPSILON);
    assert_eq!(px[blue + 6], px[blue + 7]);
}

#[test]
fn unresolved_palette_switch_follows_fill_and_can_be_disabled() {
    use filmcraft_project::{Param, ParamValue as V, graphic};
    let mut e = graphic::new_text_layer("Test", filmcraft_geom::Vec2::new(0., 0.), 32.);
    for (name, value) in [
        ("fc_source_glow", V::Bool(true)),
        ("fc_glow_a", V::Color([1.; 4])),
        ("fill_color", V::Color([1., 0.5, 0., 1.])),
        ("fc_glow_radius", V::Float(10.)),
        ("fc_glow_gain", V::Float(1.)),
        ("fc_glow_threshold", V::Float(0.5)),
    ] {
        e.params.insert(name.into(), Param::new(value));
    }
    let Some(g) = Glow::read(&e, Tick::ZERO) else { panic!("missing native glow") };
    assert_eq!(g.bright, [1., 0.5, 0., 1.]);
    assert!((g.cutoff - 0.214).abs() < 0.001);
    e.params.insert("fc_source_glow".into(), Param::new(V::Bool(false)));
    assert!(Glow::read(&e, Tick::ZERO).is_none());
}

#[test]
fn additive_halo_uses_source_order_and_alpha_threshold() {
    let mut glow =
        Glow { bright: [1., 0., 0., 1.], dim: [1., 0., 0., 1.], original: false, additive: true, alpha_only: true, radius: 3., gain: 1., cutoff: 0.75 };
    let mut dark = vec![0.; 9 * 9 * 4];
    let i = 4 * (4 * 9 + 4);
    dark[i + 3] = 1.;
    let draw = |g: Glow| {
        let mut v = dark.clone();
        g.paint(&mut v, 9, 9, 1.);
        v
    };
    let lit = draw(glow);
    assert!(lit[i] > 0. && lit[i + 4] > 0.);
    assert_eq!(lit[i + 3], 1.);
    assert!((glow.combine(0.5, 0.5, 0.4, 0.4) - 0.7).abs() < 1e-6);
    glow.additive = false;
    let behind = draw(glow);
    assert_eq!(behind[i], 0.);
    assert_eq!(behind[i + 4], lit[i + 4]);
    glow.alpha_only = false;
    assert_eq!(draw(glow), dark);
}
