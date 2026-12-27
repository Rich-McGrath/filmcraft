//! Mask coverage (CPU reference; `filmcraft_gpu::GpuMask` runs the same math in WGSL).
//!
//! Each [`Mask`] is flattened to a polygon in working-image pixels (chord error ≤ 0.05 px). For
//! a pixel centre `p` the signed distance `sd` to the polygon (positive inside, nonzero winding)
//! gives the coverage
//!
//! ```text
//! s  = sd + expansion
//! w  = max(feather, 1)
//! u  = clamp(s / w + 0.5, 0, 1)
//! c  = lerp(u, smoothstep(u), min(feather, 1))
//! m  = opacity · (inverted ? 1 − c : c)
//! ```
//!
//! so a hard mask (feather 0) is the analytic box-filtered coverage of the edge (a one-pixel
//! linear ramp across the boundary: exact for straight edges, antialiased everywhere), and a
//! feathered mask falls off smoothly over `feather` pixels centred on the (expanded) edge — a true
//! distance falloff, so corners round off and the width is the same along the whole contour.
//! Masks combine top to bottom with their [`MaskMode`]. All of this runs in linear light on the
//! premultiplied working image: a masked effect is `lerp(original, effected, coverage)` per
//! channel, an opacity mask scales the layer's premultiplied pixels.

use filmcraft_project::{EffectInstance, Mask, MaskMode};
use filmcraft_time::Tick;
use rayon::prelude::*;

use crate::image::Image;

/// Flattening tolerance in working pixels.
pub const FLATTEN_TOLERANCE: f64 = 0.05;

/// One mask ready for rasterizing, in working-image pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct FlatMask {
    /// Closed polygon (last vertex connects to the first).
    pub pts: Vec<[f32; 2]>,
    pub feather: f32,
    pub expansion: f32,
    /// 0..1.
    pub opacity: f32,
    pub inverted: bool,
    pub mode: MaskMode,
}

/// Flatten the active masks (mode ≠ None) at clip time `t`. `px_scale` = working pixels per clip pixel.
pub fn prepare(masks: &[Mask], t: Tick, px_scale: f32) -> Vec<FlatMask> {
    let s = px_scale as f64;
    masks
        .iter()
        .filter(|m| m.mode != MaskMode::None)
        .map(|m| {
            let path = m.path_at(t);
            let pts = path.flatten(FLATTEN_TOLERANCE / s.max(1e-6)).into_iter().map(|p| [(p.x * s) as f32, (p.y * s) as f32]).collect();
            FlatMask {
                pts,
                feather: (m.feather.f64_at(t).max(0.0) * s) as f32,
                expansion: (m.expansion.f64_at(t) * s) as f32,
                opacity: (m.opacity.f64_at(t) / 100.0).clamp(0.0, 1.0) as f32,
                inverted: m.inverted,
                mode: m.mode,
            }
        })
        .collect()
}

/// The falloff of a signed (expanded) distance for a feather width.
#[inline]
pub fn falloff(s: f32, feather: f32) -> f32 {
    let w = feather.max(1.0);
    let u = (s / w + 0.5).clamp(0.0, 1.0);
    let smooth = u * u * (3.0 - 2.0 * u);
    u + (smooth - u) * feather.min(1.0)
}

/// Distance band beyond which coverage is saturated (0 or 1).
fn band(m: &FlatMask) -> f32 {
    m.expansion.abs() + m.feather.max(1.0) * 0.5 + 1.0
}

#[inline]
fn seg_dist2(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let (qx, qy) = (px - a[0], py - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 { ((qx * dx + qy * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
    let (ex, ey) = (qx - dx * t, qy - dy * t);
    ex * ex + ey * ey
}

// Batch a long feather band into independent samples. Keep the original
// projection and rounding order, including the absolute pixel index.
// Packed signed conversions are available on the baseline x86 target.
#[inline]
fn update_band(out: &mut [f32], lo: usize, left: f32, step: f32, py: f32, a: [f32; 2], c: [f32; 2]) {
    let mut x = lo;
    let mut rest = out;
    if lo.saturating_add(rest.len()) <= i32::MAX as usize {
        let (blocks, tail) = rest.as_chunks_mut::<8>();
        for block in blocks {
            let first = x as i32;
            *block = std::array::from_fn(|j| {
                let px = left + ((first + j as i32) as f32 + 0.5) * step;
                let d2 = seg_dist2(px, py, a, c);
                // The accumulator starts at the squared band radius. A
                // degenerate projection must never replace a finite value.
                if d2 < block[j] { d2 } else { block[j] }
            });
            x += 8;
        }
        rest = tail;
    }
    for d2 in rest {
        let px = left + (x as f32 + 0.5) * step;
        *d2 = d2.min(seg_dist2(px, py, a, c));
        x += 1;
    }
}

// Bound the part of a long diagonal that can reach this row. Any
// contributing closest point must lie within b in BOTH axes. Use the
// same rounded deltas as seg_dist2, with slack for the f32 product and
// subtraction in each residual. Retain the original box as an outer cap.
fn edge_span(a: [f32; 2], c: [f32; 2], py: f32, b: f32) -> (f32, f32) {
    let full = (a[0].min(c[0]) - b, a[0].max(c[0]) + b);
    let (dx, dy, qy) = (c[0] - a[0], c[1] - a[1], py - a[1]);
    if dx.abs() <= 2. * b || dy.abs() <= 2. * b || !dx.is_finite() || !dy.is_finite() || !qy.is_finite() {
        return full;
    }
    let (dx, dy, qy, x, b) = (dx as f64, dy as f64, qy as f64, a[0] as f64, b as f64);
    let eps = 8. * f32::EPSILON as f64;
    let pad_y = b + eps * (dy.abs() + qy.abs() + b);
    let pad_x = b + eps * (x.abs() + dx.abs() + b);
    let at = |y: f64| x + dx * (y / dy).clamp(0., 1.);
    let (p, q) = (at(qy - pad_y), at(qy + pad_y));
    (full.0.max((p.min(q) - pad_x) as f32), full.1.min((p.max(q) + pad_x) as f32))
}

#[inline]
fn first_sample(mut end: usize, before: impl Fn(usize) -> bool) -> usize {
    let mut start = 0;
    while start < end {
        let mid = start + (end - start) / 2;
        if before(mid) {
            start = mid + 1;
        } else {
            end = mid;
        }
    }
    start
}

/// A worker can reuse the same storage across rows and mask layers.
#[derive(Default)]
pub(crate) struct Scanline {
    crossings: Vec<(f32, i32)>,
    bands: Vec<(usize, usize)>,
}

/// Coverage of one mask for row `y` into `out` (length = width). Reference per-row algorithm:
/// winding from the row's sorted edge crossings, distance only against edges within the band.
pub(crate) fn mask_row(m: &FlatMask, py: f32, left: f32, step: f32, out: &mut [f32], scratch: &mut Scanline) {
    let n = m.pts.len();
    let b = band(m);
    let value = |sd: f32| {
        let c = falloff(sd + m.expansion, m.feather);
        m.opacity * if m.inverted { 1.0 - c } else { c }
    };
    if n < 3 {
        out.fill(value(-b));
        return;
    }
    // crossings of the scanline with the polygon edges (x, direction)
    let Scanline { crossings: cross, bands } = scratch;
    cross.clear();
    bands.clear();
    // Accumulate distances in the output itself. The sample positions are
    // monotone even when a sheared row has a large negative origin. Search
    // those exact positions rather than rounding inverse-mapped endpoints.
    let px_at = |x: usize| left + (x as f32 + 0.5) * step;
    let b2 = b * b;
    for i in 0..n {
        let a = m.pts[i];
        let c = m.pts[(i + 1) % n];
        if (a[1] <= py) != (c[1] <= py) {
            let t = (py - a[1]) / (c[1] - a[1]);
            cross.push((a[0] + (c[0] - a[0]) * t, if c[1] > a[1] { 1 } else { -1 }));
        }
        if py >= a[1].min(c[1]) - b && py <= a[1].max(c[1]) + b {
            let (x0, x1) = edge_span(a, c, py, b);
            let lo = first_sample(out.len(), |x| px_at(x) < x0);
            let hi = first_sample(out.len(), |x| px_at(x) <= x1);
            if lo < hi {
                if bands.is_empty() {
                    out.fill(b2);
                }
                // Very detailed paths can touch most of the row. Keep a
                // bounded interval list and shade the whole row on overflow.
                if bands.len() < 16 {
                    bands.push((lo, hi));
                } else {
                    bands[0] = (0, out.len());
                }
                update_band(&mut out[lo..hi], lo, left, step, py, a, c);
            }
        }
    }
    if bands.is_empty() && cross.is_empty() {
        out.fill(value(-b2.sqrt()));
        return;
    }
    cross.sort_by(|p, q| p.0.total_cmp(&q.0));
    bands.sort_unstable();
    // Winding changes only after a crossing. Find each boundary with
    // the same device-space sample formula, then shade contiguous runs.
    // This keeps the inner distance loop independent of edge traversal.
    let mut start = 0;
    let mut wind = 0;
    // Only edge intervals can differ from the initial distance. Copy the
    // saturated value over the gaps, carrying a straddling interval across
    // winding changes. Overlapping intervals must be shaded only once.
    let mut band_index = 0;
    let width = out.len();
    let mut shade = |mut x: usize, end: usize, inside: bool| {
        let saturated = value(if inside { b2.sqrt() } else { -b2.sqrt() });
        while let Some(&(lo, hi)) = bands.get(band_index) {
            if lo >= end {
                break;
            }
            if x < lo {
                out[x..lo].fill(saturated);
                x = lo;
            }
            if x < hi {
                let stop = end.min(hi);
                let row = &mut out[x..stop];
                if inside {
                    for v in row {
                        *v = value(v.sqrt());
                    }
                } else {
                    for v in row {
                        *v = value(-v.sqrt());
                    }
                }
                x = stop;
            }
            if hi > end {
                break;
            }
            band_index += 1;
        }
        out[x..end].fill(saturated);
    };
    for &(edge, direction) in cross.iter() {
        if edge.is_nan() {
            break;
        }
        let end = start + first_sample(width - start, |i| px_at(start + i) <= edge);
        shade(start, end, wind != 0);
        start = end;
        wind += direction;
    }
    shade(start, width, wind != 0);
}

/// Combined coverage of `masks` over a `w`×`h` image, or `None` when there is no active mask
/// (the effect applies everywhere).
pub fn coverage(masks: &[FlatMask], w: usize, h: usize) -> Option<Vec<f32>> {
    let first = masks.iter().find(|m| m.mode != MaskMode::None)?;
    let start = first.mode.start();
    let mut acc = vec![start; w * h];
    if w == 0 {
        return Some(acc);
    }
    acc.par_chunks_mut(w).enumerate().for_each_init(
        || (vec![0.0f32; w], Scanline::default()),
        |(tmp, scratch), (y, row)| {
            for m in masks.iter().filter(|m| m.mode != MaskMode::None) {
                mask_row(m, y as f32 + 0.5, 0., 1., tmp, scratch);
                for (a, v) in row.iter_mut().zip(tmp.iter()) {
                    *a = m.mode.combine(*a, *v).clamp(0.0, 1.0);
                }
            }
        },
    );
    Some(acc)
}

/// Coverage of an effect's masks on a working image (`px_scale` working px per clip px).
pub fn effect_coverage(masks: &[Mask], t: Tick, px_scale: f32, w: usize, h: usize) -> Option<Vec<f32>> {
    if masks.is_empty() {
        return None;
    }
    coverage(&prepare(masks, t, px_scale), w, h)
}

/// `img = lerp(original, img, cov)` on premultiplied pixels.
pub fn mix(img: &mut Image, original: &Image, cov: &[f32]) {
    img.px.par_chunks_mut(4).zip(original.px.par_chunks(4)).zip(cov.par_iter()).for_each(|((p, o), &c)| {
        for k in 0..4 {
            p[k] = o[k] + (p[k] - o[k]) * c;
        }
    });
}

/// Scale premultiplied pixels by coverage (opacity masks).
pub fn scale_by(img: &mut Image, cov: &[f32]) {
    img.px.par_chunks_mut(4).zip(cov.par_iter()).for_each(|(p, &c)| {
        for v in p {
            *v *= c;
        }
    });
}

/// Apply an effect limited to its masks (Premiere: a masked effect only applies inside the mask).
pub fn apply_effect(img: &mut Image, e: &EffectInstance, cx: &crate::effects::FxCtx) {
    if !e.enabled || e.masks.is_empty() {
        crate::effects::apply(img, e, cx);
        return;
    }
    let Some(cov) = effect_coverage(&e.masks, cx.t, cx.mask_scale, img.w, img.h) else {
        crate::effects::apply(img, e, cx);
        return;
    };
    let original = img.clone();
    crate::effects::apply(img, e, cx);
    mix(img, &original, &cov);
}

/// Apply the masks of an item's Opacity effect to its layer (before Motion), if any.
pub fn apply_opacity_masks(img: &mut Image, item: &filmcraft_project::TrackItem, t: Tick, px_scale: f32) {
    let Some(op) = item.effect("opacity").filter(|e| e.enabled && !e.masks.is_empty()) else { return };
    if let Some(cov) = effect_coverage(&op.masks, t, px_scale, img.w, img.h) {
        scale_by(img, &cov);
    }
}

/// Brute-force coverage of one pixel (every edge; the definition the row algorithm and the WGSL
/// shader implement). For tests and documentation.
pub fn coverage_at(masks: &[FlatMask], x: f32, y: f32) -> Option<f32> {
    let first = masks.iter().find(|m| m.mode != MaskMode::None)?;
    let mut acc = first.mode.start();
    for m in masks.iter().filter(|m| m.mode != MaskMode::None) {
        let n = m.pts.len();
        let mut wind = 0;
        let mut d2 = f32::INFINITY;
        for i in 0..n {
            let a = m.pts[i];
            let c = m.pts[(i + 1) % n];
            if (a[1] <= y) != (c[1] <= y) {
                let t = (y - a[1]) / (c[1] - a[1]);
                if a[0] + (c[0] - a[0]) * t < x {
                    wind += if c[1] > a[1] { 1 } else { -1 };
                }
            }
            d2 = d2.min(seg_dist2(x, y, a, c));
        }
        let d = if n < 3 { band(m) } else { d2.sqrt().min(band(m)) };
        let sd = if wind != 0 && n >= 3 { d } else { -d };
        let c = falloff(sd + m.expansion, m.feather);
        let v = m.opacity * if m.inverted { 1.0 - c } else { c };
        acc = m.mode.combine(acc, v).clamp(0.0, 1.0);
    }
    Some(acc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_geom::Vec2;
    use filmcraft_project::MaskPath;

    #[test]
    fn batched_feather_distances_match_independent_point_projections() {
        for (start, len, left, step) in [(0, 7, 0., 1.), (137, 1919, -183.1, 0.37), (9, 256, -13., 2.25)] {
            let mut actual = vec![512.25; len];
            let mut expected = actual.clone();
            for (a, b) in [([9., 4.], [9., 4.]), ([-60., 3.75], [305., 74.1]), ([29., 71.], [-28., -81.])] {
                update_band(&mut actual, start, left, step, 25.3, a, b);
                for (j, distance) in expected.iter_mut().enumerate() {
                    let px = left + ((start + j) as f32 + 0.5) * step;
                    *distance = distance.min(seg_dist2(px, 25.3, a, b));
                }
                assert!(actual.iter().zip(&expected).all(|(a, b)| a.to_bits() == b.to_bits()));
            }
        }
    }

    fn mask(path: MaskPath, feather: f64) -> Mask {
        let mut m = Mask::new("m", path);
        m.feather.value = filmcraft_project::ParamValue::Float(feather);
        m
    }

    #[test]
    fn hard_rect_is_exact_box_coverage() {
        // rect edges on pixel boundaries → exactly 1 inside, 0 outside; half-pixel edge → 0.5
        let m = mask(MaskPath::rect(2.0, 2.0, 6.5, 6.0), 0.0);
        let c = effect_coverage(&[m], Tick(0), 1.0, 10, 10).unwrap();
        assert_eq!(c[3 * 10 + 3], 1.0);
        assert_eq!(c[3 * 10 + 1], 0.0);
        assert!((c[3 * 10 + 6] - 0.5).abs() < 1e-6, "{}", c[3 * 10 + 6]);
        assert_eq!(c[8 * 10 + 3], 0.0);
    }

    #[test]
    fn ellipse_area_matches_analytic() {
        let (rx, ry) = (37.3, 21.7);
        let m = mask(MaskPath::ellipse(Vec2::new(50.2, 40.1), Vec2::new(rx, ry)), 0.0);
        let c = effect_coverage(&[m], Tick(0), 1.0, 100, 80).unwrap();
        let area: f64 = c.iter().map(|v| *v as f64).sum();
        let exact = std::f64::consts::PI * rx * ry;
        assert!((area - exact).abs() / exact < 0.002, "{area} vs {exact}");
    }

    #[test]
    fn feather_is_a_symmetric_distance_falloff() {
        let m = mask(MaskPath::rect(20.0, -100.0, 200.0, 200.0), 10.0);
        let c = effect_coverage(&[m], Tick(0), 1.0, 60, 4).unwrap();
        // edge at x = 20: 0.5 there, saturated 5 px away, symmetric
        let at = |x: usize| c[x];
        assert!((at(19) + at(20) - 1.0).abs() < 1e-5, "{} {}", at(19), at(20));
        assert!(at(13) < 1e-6 && at(26) > 1.0 - 1e-6, "{} {}", at(13), at(26));
        for x in 14..26 {
            assert!(at(x + 1) >= at(x), "monotonic");
        }
    }

    #[test]
    fn expansion_inverted_opacity_modes() {
        let mut m = mask(MaskPath::rect(10.0, 10.0, 20.0, 20.0), 0.0);
        m.expansion.value = filmcraft_project::ParamValue::Float(5.0);
        let c = effect_coverage(std::slice::from_ref(&m), Tick(0), 1.0, 30, 30).unwrap();
        assert_eq!(c[15 * 30 + 6], 1.0, "expanded by 5");
        assert_eq!(c[15 * 30 + 4], 0.0);
        m.inverted = true;
        m.opacity.value = filmcraft_project::ParamValue::Float(50.0);
        let c = effect_coverage(&[m.clone()], Tick(0), 1.0, 30, 30).unwrap();
        assert_eq!(c[15 * 30 + 15], 0.0);
        assert_eq!(c[2], 0.5);
        // subtract a hole from a big rect
        let mut big = mask(MaskPath::rect(0.0, 0.0, 30.0, 30.0), 0.0);
        big.mode = MaskMode::Add;
        let mut hole = mask(MaskPath::rect(10.0, 10.0, 20.0, 20.0), 0.0);
        hole.mode = MaskMode::Subtract;
        let c = effect_coverage(&[big, hole], Tick(0), 1.0, 30, 30).unwrap();
        assert_eq!(c[15 * 30 + 15], 0.0);
        assert_eq!(c[5 * 30 + 5], 1.0);
    }

    #[test]
    fn diagonal_spans_preserve_transformed_feather_samples() {
        let (l, r) = edge_span([0., 0.], [3840., 2160.], 1080., 8.);
        assert!(l < 1920. && r > 1920. && r - l < 50.);
        for (feather, expansion) in [(0., 0.), (0.75, -1.25), (6., 3.), (80., -12.)] {
            let m = FlatMask {
                pts: vec![[-100., -20.], [3850., 2160.], [3800., -30.], [10., 2150.], [10., 2150.]],
                feather,
                expansion,
                opacity: 0.7,
                inverted: true,
                mode: MaskMode::Add,
            };
            let mut row = vec![0.; 3840];
            for (left, step, y) in [(-15.5, 1., 0.5), (-500., 1.4, 1079.75), (1900., 0.03125, 1080.), (20., 1., 2159.5), (0., 1., -500.)] {
                mask_row(&m, y, left, step, &mut row, &mut Scanline::default());
                for (i, &actual) in row.iter().enumerate() {
                    let x = left + (i as f32 + 0.5) * step;
                    assert_eq!(actual, coverage_at(std::slice::from_ref(&m), x, y).unwrap(), "x={x} y={y} feather={feather}");
                }
            }
        }
    }

    #[test]
    fn reused_scanlines_match_point_coverage_across_overlapping_bands_and_empty_rows() {
        let mut scratch = Scanline::default();
        let mut row = [f32::NAN; 257];
        for count in [24, 6, 4] {
            let m = FlatMask {
                pts: (0..count).map(|i| [8. + i as f32 * 9., if i % 2 == 0 { 2. } else { 32. }]).collect(),
                expansion: -2.,
                feather: 12.,
                opacity: 0.75,
                inverted: true,
                mode: MaskMode::Add,
            };
            for y in [9.5, 17.5, 32., 64., 4.] {
                mask_row(&m, y, -2., 1., &mut row, &mut scratch);
                for (x, v) in row.iter().enumerate() {
                    let expected = coverage_at(std::slice::from_ref(&m), x as f32 - 1.5, y).unwrap();
                    assert_eq!(v.to_bits(), expected.to_bits(), "vertex count {count} at {x}, {y}");
                }
            }
        }
    }

    #[test]
    fn row_algorithm_matches_brute_force() {
        let mut a = mask(MaskPath::ellipse(Vec2::new(30.0, 25.0), Vec2::new(20.0, 12.0)), 6.0);
        a.expansion.value = filmcraft_project::ParamValue::Float(-2.0);
        let mut b = mask(MaskPath::polygon(&[Vec2::new(5.0, 5.0), Vec2::new(50.0, 10.0), Vec2::new(20.0, 45.0)]), 0.0);
        b.mode = MaskMode::Difference;
        b.inverted = true;
        let flat = prepare(&[a, b], Tick(0), 0.8);
        let (w, h) = (48, 40);
        let c = coverage(&flat, w, h).unwrap();
        for y in 0..h {
            for x in 0..w {
                let r = coverage_at(&flat, x as f32 + 0.5, y as f32 + 0.5).unwrap();
                assert!((r - c[y * w + x]).abs() < 1e-5, "({x},{y}) {r} vs {}", c[y * w + x]);
            }
        }
    }

    /// An effect's mask outline is placed by the uncapped ratio, not the capped effect-size scale.
    #[test]
    fn effect_masks_use_the_uncapped_scale() {
        let mut e = filmcraft_project::find_effect("invert").unwrap().instance();
        e.masks.push(mask(MaskPath::rect(0.0, 0.0, 4.0, 8.0), 0.0));
        let cx = crate::effects::FxCtx {
            t: Tick(0),
            px_scale: 0.1,
            mask_scale: 2.0,
            seconds: 0.0,
            timecode: "",
            clip_name: "",
            project: None,
            env: None,
            frame_rate: 24.0,
            working: filmcraft_color::WorkingSpace::Rec709,
        };
        let mut img = Image::filled(8, 8, [1.0, 1.0, 1.0, 1.0]);
        apply_effect(&mut img, &e, &cx);
        // the 4-wide mask covers all 8 working pixels at 2 working px per clip px
        assert!(img.px.chunks(4).all(|p| p[0] < 0.5), "mask did not cover the whole image");
    }
}
