//! Project masked layer alpha away from a point light before glow and group fades.
use super::{EffectInstance, Glow, Mask, Tick, Xform, apply, mask, premul_linear, xform_scale};
use filmcraft_project::ParamValue as V;
use rayon::prelude::*;

#[derive(Clone, Copy, Debug)]
pub(super) struct Lighting {
    pub glow: Option<Glow>,
    pub radial: Option<Radial>,
}
#[derive(Clone, Copy, Debug)]
pub(super) struct Radial {
    source: (f32, f32),
    factor: f32,
    sigma: f32,
    only: bool,
    color: [f32; 4],
    influence: f32,
}
impl Radial {
    pub fn read(e: &EffectInstance, t: Tick, m: &Xform) -> Option<Self> {
        let value = |k: &str| Some(e.params.get(k)?.value_at(t));
        if matches!(value("fc_radial_enabled"), Some(V::Bool(false))) {
            return None;
        }
        let V::Vec2(p) = value("fc_radial_light")? else { return None };
        let V::Color(mut color) = value("fc_radial_color")? else { return None };
        let V::Bool(only) = value("fc_radial_only")? else { return None };
        let scalar = |k, max| value(k)?.as_f64().filter(|v| (0.0..=max).contains(v)).map(|v| v as f32);
        let source = apply(m, p.x as f32, p.y as f32);
        if !source.0.is_finite() || !source.1.is_finite() || !color.iter().all(|v| v.is_finite()) {
            return None;
        }
        // Keep the linked swatch unmodified in the editor. Evaluate the
        // expression at render time so a subsequent edit uses the same divisor.
        if e.params.contains_key("fc_radial_divisor") {
            let d = scalar("fc_radial_divisor", 100000.)?;
            if d < 0.0001 {
                return None;
            }
            color = color.map(|v| (v / d).clamp(0., 1.));
        }
        color[3] *= scalar("fc_radial_opacity", 100.)? / 100.;
        // Estimate projection as fractional growth around the light.
        let factor = 1. + scalar("fc_radial_distance", 1000.)? / 100.;
        let sigma = (scalar("fc_radial_softness", 1000.)? * xform_scale(m) / 3.).min(170.);
        let influence = scalar("fc_radial_influence", 1.)?;
        Some(Self { source, factor, sigma, only, color: premul_linear(color), influence })
    }
    pub fn pad(self) -> f32 {
        3. * self.sigma + 3.
    }
    pub fn bounds(self, [x, y, r, b]: [f32; 4]) -> [f32; 4] {
        let (u, v) = self.source;
        let p = self.pad();
        [u + (x - u) * self.factor - p, v + (y - v) * self.factor - p, u + (r - u) * self.factor + p, v + (b - v) * self.factor + p]
    }
    pub fn paint(self, px: &mut [f32], w: usize, h: usize, x: i32, y: i32) {
        if self.color[3] <= 0. && !self.only {
            return;
        }
        let (u, v) = (self.source.0 - x as f32 - 0.5, self.source.1 - y as f32 - 0.5);
        let sample = |i: usize, c: usize| {
            let a = u + ((i % w) as f32 - u) / self.factor;
            let b = v + ((i / w) as f32 - v) / self.factor;
            if !(a > -1. && b > -1. && a < w as f32 && b < h as f32) {
                return 0.;
            }
            let (l, t) = (a.floor() as i32, b.floor() as i32);
            let at = |xx: i32, yy: i32| if (xx as usize) < w && (yy as usize) < h { px[4 * (yy as usize * w + xx as usize) + c] } else { 0. };
            let tx = a - l as f32;
            let ty = b - t as f32;
            let row = |yy| at(l, yy) * (1. - tx) + at(l + 1, yy) * tx;
            row(t) * (1. - ty) + row(t + 1) * ty
        };
        let plane = |c| {
            let mut coverage = Mask::new(w, h);
            coverage.a.par_iter_mut().enumerate().for_each(|(i, a)| *a = sample(i, c));
            mask::blur_owned(coverage, self.sigma)
        };
        let alpha = plane(3);
        let rgb = (self.influence > 0.).then(|| [plane(0), plane(1), plane(2)]);
        px.par_chunks_exact_mut(4).enumerate().for_each(|(i, p)| {
            if self.only {
                p.fill(0.);
            }
            let remain = 1. - p[3];
            for c in 0..3 {
                let flat = self.color[c] * alpha.a[i];
                let shade = rgb.as_ref().map_or(flat, |v| flat + (v[c].a[i] * self.color[3] - flat) * self.influence);
                p[c] += remain * shade;
            }
            p[3] += remain * self.color[3] * alpha.a[i];
        });
    }
}

#[test]
fn radial_projection_preserves_source_and_shadow_only_uses_projected_alpha() {
    let mut px = vec![0.; 4 * 7];
    px[8..12].copy_from_slice(&[0., 1., 0., 1.]);
    let shadow = Radial { source: (10.5, 5.5), factor: 2., sigma: 0., only: false, color: [0.5, 0., 0., 0.5], influence: 0. };
    let mut only = px.clone();
    shadow.paint(&mut px, 7, 1, 10, 5);
    assert_eq!(px[8..12], [0., 1., 0., 1.]);
    assert_eq!(px[16..20], [0.5, 0., 0., 0.5]);
    assert_eq!(px[15], 0.25);
    Radial { only: true, influence: 1., ..shadow }.paint(&mut only, 7, 1, 10, 5);
    assert_eq!(only[11], 0.);
    assert_eq!(only[16..20], [0., 0.5, 0., 0.5]);
}
