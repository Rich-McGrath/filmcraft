//! Bounded approximation of a thresholded glow on a masked graphic.
//! Composite a soft colored halo behind the visible pixels in linear space.
use super::{EffectInstance, Mask, Tick, mask, premul_linear};

#[derive(Clone, Copy, Debug)]
pub(super) struct Glow {
    bright: [f32; 4],
    dim: [f32; 4],
    original: bool,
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
        let cutoff = filmcraft_color::srgb_to_linear(scalar("fc_glow_threshold", 1.)?);
        (radius > 0. && gain > 0.).then_some(Self { bright, dim, original, radius, gain, cutoff })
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
            if lum >= p[3] * self.cutoff && p[3] > 0. {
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
                        p[i] += (1. - p[3]) * (v * self.gain).min(1.) * (c / v).clamp(0., 1.);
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
            let weight = f * (1. - p[3]);
            for k in 0..4 {
                p[k] += weight * (b[k] + (a[k] - b[k]) * f);
            }
        }
    }
}

#[test]
fn halo_uses_visible_luminance_and_preserves_opaque_source() {
    let mut px = vec![0.; 9 * 9 * 4];
    px[160..164].fill(1.);
    let glow = Glow { bright: [1., 0., 0., 1.], dim: [1., 0., 0., 1.], original: false, radius: 4., gain: 1., cutoff: 0.5 };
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
    let g = Glow { bright: [1.; 4], dim: [1.; 4], original: true, radius: 3., gain: 2., cutoff: 0. };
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
