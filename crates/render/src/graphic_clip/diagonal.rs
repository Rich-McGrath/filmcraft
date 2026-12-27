//! A diagonal selection crosses glyphs, borders and knockout cuts.
//! Translate their composited pixels once, after nested masks are resolved.
use super::{Affine, Arc, Blend, EffectInstance, Image, LayerRaster, LayerSpec, Tick, bands, compose_tight, native_mask};
use rayon::prelude::*;

pub(super) fn project(
    effects: &[EffectInstance],
    layers: &[(usize, LayerSpec)],
    t: Tick,
    layout: bands::Layout,
    m: &Affine,
    (w, h): (usize, usize),
    rasters: &[Arc<LayerRaster>],
) -> Option<Arc<LayerRaster>> {
    let distance = effects.iter().find_map(|e| e.params.get("fc_diagonal_shift"))?.value_at(t).as_f64()?;
    if !distance.is_finite() || distance <= 0. || distance > 200. {
        return None;
    }
    // Avoid flattening additional artwork or a backdrop-dependent blend.
    if layers.iter().any(|(i, s)| {
        s.enabled
            && s.transform.opacity > 0.
            && !["fc_text_group_decoration", "fc_text_instance", "fc_cutout_band", "fc_glyph_pass"].iter().any(|key| effects[*i].params.contains_key(*key))
    }) || rasters.iter().any(|r| r.blend != Blend::Normal)
    {
        return None;
    }
    let carrier = layers.iter().map(|(i, _)| &effects[*i]).find(|e| e.params.contains_key("fc_cutout_band"))?;
    let (phase, intercept) = native_mask::slide(carrier, t)?;
    let [left, top, right, bottom] = layout.ink;
    let half = (right - left) * intercept;
    let center = (left + right - top - bottom) * 0.5;
    let lane = Lane::new(m, center, half, distance * phase)?;
    let bounds = super::tight_bounds(rasters, w, h)?;
    let [x0, y0, x1, y1] = lane.expanded(bounds, w, h)?;
    let (src, x, y) = compose_tight(rasters, w, h)?;
    let mut dst = Image::new((x1 - x0) as usize, (y1 - y0) as usize);
    let width = dst.w;
    dst.px.par_chunks_exact_mut(4 * width).with_min_len(16).enumerate().for_each(|(j, row)| {
        for (i, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (px, py) = (x0 + i as i32, y0 + j as i32);
            *p = lane.sample(&src, px - x, py - y, px, py);
        }
    });
    Some(Arc::new(LayerRaster { x: x0, y: y0, img: dst, blend: Blend::Normal, encoded_over: rasters[0].encoded_over }))
}

// The two edges are lines of constant x-y in canvas space. Invert only
// that coordinate so rotation and nonuniform monitor zoom stay aligned.
struct Lane {
    ax: f32,
    ay: f32,
    bias: f32,
    radius: f32,
    dx: f32,
    dy: f32,
}
impl Lane {
    fn new(m: &Affine, center: f64, half: f64, distance: f64) -> Option<Self> {
        let det = m.a * m.d - m.b * m.c;
        if det.abs() < 1e-8 || !det.is_finite() || !(0.5..=16384.).contains(&half) {
            return None;
        }
        let (ax, ay) = ((m.d + m.b) / det, -(m.c + m.a) / det);
        let norm = ax.hypot(ay);
        let vals =
            [ax / norm, ay / norm, (-center - ax * m.e - ay * m.f) / norm, half / norm, (m.a + m.c) * distance, (m.b + m.d) * distance].map(|x| x as f32);
        let [ax, ay, bias, radius, dx, dy] = vals;
        vals.into_iter().all(|v| v.is_finite() && v.abs() < 1e7).then_some(Self { ax, ay, bias, radius, dx, dy })
    }
    fn expanded(&self, [l, t, r, b]: [i32; 4], w: usize, h: usize) -> Option<[i32; 4]> {
        let x0 = (l - (self.dx.ceil() as i32).max(0)).max(0);
        let y0 = (t - (self.dy.ceil() as i32).max(0)).max(0);
        let x1 = (r - (self.dx.floor() as i32).min(0)).min(w as i32);
        let y1 = (b - (self.dy.floor() as i32).min(0)).min(h as i32);
        (x0 < x1 && y0 < y1 && (x1 - x0) as usize <= (16 << 20) / (y1 - y0) as usize).then_some([x0, y0, x1, y1])
    }
    fn sample(&self, src: &Image, x: i32, y: i32, px: i32, py: i32) -> [f32; 4] {
        let v = self.ax * (px as f32 + 0.5) + self.ay * (py as f32 + 0.5) + self.bias;
        let weight = (self.radius + 0.5 - v.abs()).clamp(0., 1.);
        let original = src.get_or_clear(x as isize, y as isize);
        if weight == 0. {
            return original;
        }
        let displaced = src.sample_bilinear(x as f32 + 0.5 + self.dx, y as f32 + 0.5 + self.dy);
        if weight == 1. {
            return displaced;
        }
        std::array::from_fn(|i| original[i] * (1. - weight) + displaced[i] * weight)
    }
}

#[test]
fn moves_only_composited_ink_in_the_lane_and_keeps_transparency() {
    let mut ink = Image::new(8, 8);
    let color = [0.125, 0.25, 0., 0.5];
    for (x, y) in [(4, 4), (7, 1)] {
        let k = (x + y * 8) * 4;
        ink.px[k..k + 4].copy_from_slice(&color);
    }
    let affine = Affine { a: 1., b: 0., c: 0., d: 1., e: 0., f: 0. };
    let lane = Lane::new(&affine, 0., 2., 2.).unwrap();
    assert_eq!(lane.sample(&ink, 2, 2, 2, 2), color);
    assert_eq!(lane.sample(&ink, 4, 4, 4, 4), [0.; 4]);
    assert_eq!(lane.sample(&ink, 7, 1, 7, 1), color);
    assert_eq!(lane.expanded([5, 5, 12, 12], 20, 20), Some([3, 3, 12, 12]));
    let rotated = Affine { a: 0., b: 2., c: -2., d: 0., e: 10., f: 0. };
    let lane = Lane::new(&rotated, 0., 2., 1.).unwrap();
    assert_eq!(lane.sample(&ink, 6, 2, 6, 2), color);
}
