//! Graphic clips: text and shape layers drawn as vectors straight into the output (no resampling),
//! with fill, up to two strokes (outer / centre / inner), a background box and a drop shadow.
//! Each layer is rasterised into a tight premultiplied linear-light image that is cached while
//! the layer and its transform stay the same.
//!
//! [`item_layer_specs`] evaluates a graphic clip's layers the way they are shown: keyframes read
//! through Responsive Design – Time, per-character style runs, responsive pins resolved (pinned
//! layers move, pinned shapes resize), and the roll / crawl offset applied to every layer.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use filmcraft_geom::{Affine, Vec2};
use filmcraft_project::graphic::{LayerContent, LayerSpec, LinearGradient, ShapeProps, Stroke, StrokeStyle, TextProps, eval_layer};
use filmcraft_project::graphic_design::{GraphicMeta, PinNode, remap_time, resolve_pins, roll_offset};
use filmcraft_project::{EffectInstance, TrackItem};
use filmcraft_text::raster::{Xform, apply, fill_into, xform_scale};
use filmcraft_text::{Align, Caps, Layout, Mask, ParagraphStyle, StrokeKind, StyleRun, TextStyle, layout_rich, mask, render};
use filmcraft_time::Tick;
use rayon::prelude::*;

use crate::blend::Blend;
use crate::graphics::{linear_ramp, premul_linear};
use crate::image::Image;

mod embedded;
mod group;
mod native_glow;
mod radial;
use radial::{Lighting, Radial};
mod bands;
mod diagonal;
mod mask_reuse;
mod native_mask;
mod nested;
mod panel;
mod passes;
mod raster_cache;
mod spatial;
mod stage_d;
pub use embedded::{item_fonts, referenced_faces, template_fonts, with_template_fonts};
use native_glow::Glow;

/// f64 affine → the text crate's f32 transform.
pub fn xform(a: &Affine) -> Xform {
    [a.a as f32, a.b as f32, a.c as f32, a.d as f32, a.e as f32, a.f as f32]
}

/// Layer pixels → graphic canvas pixels (position / anchor / scale / rotation).
pub fn layer_matrix(spec: &LayerSpec) -> Affine {
    let t = &spec.transform;
    let mut m = Affine::motion(t.position, t.scale, t.rotation, t.anchor);
    if let Some(g) = &spec.appearance.grid {
        let dx = m.a * g.shear;
        let dy = m.b * g.shear;
        m.c += dx;
        m.d += dy;
        m.e -= dx * t.anchor.y;
        m.f -= dy * t.anchor.y;
    }
    m
}

/// Text style + paragraph style of a text layer.
pub fn text_styles(t: &TextProps) -> (TextStyle, ParagraphStyle) {
    (
        TextStyle {
            family: if t.font.is_empty() { filmcraft_text::fonts::DEFAULT_FAMILY.into() } else { t.font.clone() },
            style: if t.style.is_empty() { "Regular".into() } else { t.style.clone() },
            size: t.size,
            tracking: t.tracking,
            kerning: t.kerning,
            ligatures: t.ligatures,
            baseline_shift: t.baseline_shift,
            faux_bold: t.faux_bold,
            faux_italic: t.faux_italic,
            caps: caps_of(t.caps),
            underline: t.underline,
            strikethrough: t.strikethrough,
        },
        ParagraphStyle {
            align: match t.align {
                1 => Align::Center,
                2 => Align::Right,
                3 => Align::Justify,
                _ => Align::Left,
            },
            leading: t.leading,
            width: (t.box_width > 0.0 && !t.vertical).then_some(t.box_width),
            height: (t.box_width > 0.0 && t.box_height > 0.0 && !t.vertical).then_some(t.box_height),
            rtl: None,
            vertical: t.vertical,
        },
    )
}

fn caps_of(c: u32) -> Caps {
    match c {
        1 => Caps::All,
        2 => Caps::Small,
        _ => Caps::Normal,
    }
}

/// The per-character style runs of a text layer as text-engine runs (overrides applied to the
/// layer's style).
pub fn text_runs(t: &TextProps, base: &TextStyle) -> Vec<StyleRun> {
    t.runs
        .iter()
        .map(|(r, c)| StyleRun {
            range: r.clone(),
            style: TextStyle {
                family: c.font.clone().filter(|f| !f.is_empty()).unwrap_or_else(|| base.family.clone()),
                style: c.font_style.clone().filter(|f| !f.is_empty()).unwrap_or_else(|| base.style.clone()),
                size: c.size.map_or(base.size, |s| s.max(0.1)),
                tracking: c.tracking.unwrap_or(base.tracking),
                baseline_shift: c.baseline_shift.unwrap_or(base.baseline_shift),
                faux_bold: c.faux_bold.unwrap_or(base.faux_bold),
                faux_italic: c.faux_italic.unwrap_or(base.faux_italic),
                caps: c.caps.map_or(base.caps, caps_of),
                underline: c.underline.unwrap_or(base.underline),
                strikethrough: c.strikethrough.unwrap_or(base.strikethrough),
                ..base.clone()
            },
        })
        .collect()
}

/// The laid-out text of a text layer (cached by the text engine).
pub fn text_layout(t: &TextProps) -> Arc<Layout> {
    let (st, ps) = text_styles(t);
    let runs = text_runs(t, &st);
    filmcraft_text::fonts::PrivateFonts::layout(|| layout_rich(&t.text, &st, &runs, &ps))
}

/// A shape layer's outline in layer pixels (centred on the layer origin).
pub fn shape_path(s: &ShapeProps) -> filmcraft_text::Path {
    let (w, h) = (s.size.0 / 2.0, s.size.1 / 2.0);
    match s.shape {
        1 => filmcraft_text::Path::ellipse(0.0, 0.0, w, h),
        2 => {
            let n = s.sides.max(3);
            let pts: Vec<(f32, f32)> = (0..n)
                .map(|i| {
                    let a = std::f32::consts::TAU * i as f32 / n as f32 - std::f32::consts::FRAC_PI_2;
                    (a.cos() * w, a.sin() * h)
                })
                .collect();
            filmcraft_text::Path::polygon(&pts)
        }
        3 if s.points.len() >= 3 => filmcraft_text::Path::polygon(&s.points.iter().map(|p| (p[0], p[1])).collect::<Vec<_>>()),
        _ => filmcraft_text::Path::round_rect(-w, -h, w, h, s.corner_radius),
    }
}

/// Visible text outline in canvas space, without line-box padding or effects.
/// Short titles only. A missing outline cannot authorize inferred reflow.
pub fn text_ink_bounds(spec: &LayerSpec) -> Option<[f64; 4]> {
    let LayerContent::Text(t) = &spec.content else { return None };
    let layout = text_layout(t);
    if layout.lines.len() != 1 || layout.glyphs.len() > 256 {
        return None;
    }
    let (x, y, r, b) = render::layout_path(&layout, &xform(&layer_matrix(spec))).bounds()?;
    let bounds = [x, y, r, b].map(f64::from);
    (bounds.iter().all(|v| v.is_finite()) && x < r && y < b).then_some(bounds)
}

/// Content bounds `[x0, y0, x1, y1]` of a layer in layer pixels (text box or shape box).
pub fn layer_local_bounds(spec: &LayerSpec) -> [f32; 4] {
    match &spec.content {
        LayerContent::Text(t) => text_layout(t).bounds,
        LayerContent::Shape(s) => match shape_path(s).bounds() {
            Some(b) => [b.0, b.1, b.2, b.3],
            None => [0.0; 4],
        },
    }
}

/// The four corners of a layer's content box in graphic canvas pixels (selection boxes, hit
/// testing, alignment), clockwise from the top-left.
pub fn layer_quad(spec: &LayerSpec) -> [Vec2; 4] {
    let b = layer_local_bounds(spec);
    let m = layer_matrix(spec);
    [Vec2::new(b[0] as f64, b[1] as f64), Vec2::new(b[2] as f64, b[1] as f64), Vec2::new(b[2] as f64, b[3] as f64), Vec2::new(b[0] as f64, b[3] as f64)]
        .map(|p| m.apply(p))
}

/// A rendered layer: premultiplied linear RGBA at device position (`x`, `y`).
#[derive(Debug)]
pub struct LayerRaster {
    pub x: i32,
    pub y: i32,
    pub img: Image,
    pub blend: Blend,
    /// Composite imported SDR paths in display space (Opacity68).
    pub encoded_over: bool,
}

fn stroke_kind(k: u32) -> StrokeKind {
    match k {
        1 => StrokeKind::Center,
        2 => StrokeKind::Inner,
        _ => StrokeKind::Outer,
    }
}

fn bbox_of(m: &Xform, b: [f32; 4], pad: f32) -> [f32; 4] {
    let pts = [(b[0] - pad, b[1] - pad), (b[2] + pad, b[1] - pad), (b[0] - pad, b[3] + pad), (b[2] + pad, b[3] + pad)];
    let mut o = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for (x, y) in pts {
        let (a, c) = apply(m, x, y);
        o = [o[0].min(a), o[1].min(c), o[2].max(a), o[3].max(c)];
    }
    o
}

fn union(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])]
}

// Many frames can be in progress at once. Avoid sending each small
// fill to the shared pool and waiting for it before the next layer.
// For larger fills split at row boundaries, keeping the same pixel math.
fn paint_rows(px: &mut [f32], mask: &Mask, local_pixels: usize, paint: impl Fn(usize, &mut [f32], &[f32]) + Sync) {
    static LEGACY: std::sync::LazyLock<bool> =
        std::sync::LazyLock::new(|| std::env::var_os("FILMCRAFT_LEGACY_PAINT_ROWS").as_deref() == Some(std::ffi::OsStr::new("1")));
    let w = mask.w;
    if w == 0 {
        return;
    }
    if !*LEGACY && mask.a.len() <= local_pixels {
        for (y, (row, coverage)) in px.chunks_mut(4 * w).zip(mask.a.chunks(w)).enumerate() {
            paint(y, row, coverage);
        }
    } else {
        let rows = if *LEGACY { 1 } else { 16384_usize.div_ceil(w) };
        px.par_chunks_mut(4 * w).zip(mask.a.par_chunks(w)).with_min_len(rows).enumerate().for_each(|(y, (row, coverage))| paint(y, row, coverage));
    }
}

/// Over-composite `c` (premultiplied) through `m` into `px` (premultiplied RGBA, same size).
fn over_mask(px: &mut [f32], m: &Mask, c: [f32; 4]) {
    if c[3] <= 0.0 {
        return;
    }
    paint_rows(px, m, 256 * 1024, |_, row, mrow| {
        for (p, &a) in row.as_chunks_mut::<4>().0.iter_mut().zip(mrow) {
            if a > 0.0 {
                let k = 1.0 - c[3] * a;
                for i in 0..4 {
                    p[i] = c[i] * a + p[i] * k;
                }
            }
        }
    });
}

fn shift_shadow(u: std::borrow::Cow<'_, Mask>, dx: i32, dy: i32, optimize: bool) -> Mask {
    if optimize { mask::shadow_offset(u, dx, dy) } else { mask::offset(&u, dx, dy) }
}

// A drop shadow starts on a transparent plane. Avoid loading the
// destination and multiplying zero by the inverse coverage per channel.
fn first_shadow(px: &mut [f32], m: &Mask, ink: [f32; 4], optimize: bool) {
    if ink[3] <= 0. {
        return;
    }
    let paint = |(pixels, alpha): (&mut [[f32; 4]], &[f32])| {
        for (p, &a) in pixels.iter_mut().zip(alpha) {
            if a > 0. {
                *p = ink.map(|v| v * a);
            }
        }
    };
    let pixels = px.as_chunks_mut::<4>().0;
    // HD frames are already processed concurrently. Keep a layer on
    // its producing worker for up to one megapixel of contiguous paint.
    if optimize && m.a.len() <= 1024 * 1024 {
        paint((pixels, &m.a));
    } else {
        pixels.par_chunks_mut(16384).zip(m.a.par_chunks(16384)).for_each(paint);
    }
}

#[test]
fn small_shadow_matches_parallel_paint() {
    let mut m = Mask::new(257, 129);
    for (i, v) in m.a.iter_mut().enumerate() {
        *v = [-0.0, 0.25, 0.9, 1.0, f32::NAN, -0.5][i % 6];
    }
    let mut serial = vec![0.; 4 * m.a.len()];
    let mut parallel = serial.clone();
    let ink = [0.125, 0.23, 0.4, 0.55];
    first_shadow(&mut serial, &m, ink, true);
    first_shadow(&mut parallel, &m, ink, false);
    assert_eq!(serial, parallel);
}

fn invert_xform(m: &Xform) -> Option<Xform> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-8 {
        return None;
    }
    let inv = 1.0 / det;
    let a = m[3] * inv;
    let b = -m[1] * inv;
    let c = -m[2] * inv;
    let d = m[0] * inv;
    Some([a, b, c, d, -(a * m[4] + c * m[5]), -(b * m[4] + d * m[5])])
}

// Repeated transfer functions dominate large animated Multiply layers.
// Interpolate bounded SDR values and keep the reference path for HDR.
const TRANSFER_STEPS: usize = 8192;
type TransferCurve = [[f32; 2]; TRANSFER_STEPS];

struct Transfer {
    encode: Box<TransferCurve>,
    decode: Box<TransferCurve>,
}
impl Transfer {
    fn shared() -> &'static Self {
        static TABLE: OnceLock<Transfer> = OnceLock::new();
        TABLE.get_or_init(|| {
            // Each RGB blend samples these curves up to nine times. Store
            // the original f32 difference once alongside its left endpoint.
            let samples = |f: fn(f32) -> f32| -> Box<TransferCurve> {
                let mut left = f(0.);
                Box::new(std::array::from_fn(|i| {
                    let right = f((i + 1) as f32 / TRANSFER_STEPS as f32);
                    let segment = [left, right - left];
                    left = right;
                    segment
                }))
            };
            Self { encode: samples(filmcraft_color::linear_to_srgb), decode: samples(filmcraft_color::srgb_to_linear) }
        })
    }
    #[inline]
    fn sample(table: &TransferCurve, x: f32) -> f32 {
        // A saturating 16-bit conversion covers every segment. Limit the
        // index only, retaining the original fraction at both endpoints.
        let u = x * TRANSFER_STEPS as f32;
        let i = (u as u16).min((TRANSFER_STEPS - 1) as u16);
        let [left, delta] = table[usize::from(i)];
        left + delta * (u - f32::from(i))
    }
    // AE's default SDR composition mixes opacity after encoding straight
    // colors. Preserve linear, premultiplied buffers beyond this operation.
    #[inline]
    fn encoded_over(&self, d: &mut [f32], s: &[f32], mode: Blend) -> bool {
        let (a, b) = (s[3], d[3]);
        if b <= 0. || a <= 0. || a > 1. || b > 1. || (0..3).any(|i| !(0.0..=a).contains(&s[i]) || !(0.0..=b).contains(&d[i])) {
            return false;
        }
        if b == 1. && matches!(mode, Blend::Normal | Blend::Multiply) {
            for i in 0..3 {
                let dst = Self::sample(&self.encode, d[i]);
                let src = Self::sample(&self.encode, s[i] / a);
                let mixed = if mode == Blend::Multiply { dst * src } else { src };
                d[i] = Self::sample(&self.decode, dst + (mixed - dst) * a);
            }
            return true;
        }
        let out = a + b * (1. - a);
        let src = std::array::from_fn(|i| Self::sample(&self.encode, s[i] / a));
        let dst = std::array::from_fn(|i| Self::sample(&self.encode, d[i] / b));
        let mixed = if mode == Blend::Normal { src } else { crate::blend::blend_rgb(mode, dst, src) };
        for i in 0..3 {
            let c = (a * (1. - b) * src[i] + b * (1. - a) * dst[i] + a * b * mixed[i].clamp(0., 1.)) / out;
            d[i] = out * Self::sample(&self.decode, c.clamp(0., 1.));
        }
        d[3] = out;
        true
    }
    #[inline]
    fn multiply(&self, d: &mut [f32], s: &[f32]) {
        let a = s[3];
        if d[3] != 1. || a <= 0. || a > 1. || (0..3).any(|c| !(0.0..=a).contains(&s[c]) || !(0.0..=1.).contains(&d[c])) {
            crate::blend::blend_pixel(d, s, Blend::Multiply);
            return;
        }
        for c in 0..3 {
            let mixed = Self::sample(&self.encode, d[c]) * Self::sample(&self.encode, s[c] / a);
            d[c] = d[c] * (1. - a) + a * Self::sample(&self.decode, mixed);
        }
    }
}

fn stop_interval<T>(stops: &[(f32, T)], t: f32) -> (&T, &T, f32) {
    let i = stops.partition_point(|(p, _)| *p <= t).clamp(1, stops.len() - 1);
    stop_pair(stops, i, t)
}

fn stop_pair<T>(stops: &[(f32, T)], i: usize, t: f32) -> (&T, &T, f32) {
    let (lo, a) = &stops[i - 1];
    let (hi, b) = &stops[i];
    let u = if hi > lo {
        ((t - lo) / (hi - lo)).clamp(0., 1.)
    } else if t >= *hi {
        1.
    } else {
        0.
    };
    (a, b, u)
}

// Adjacent pixels of a gradient usually share a stop interval. The
// first and last pairs also cover samples beyond the ends of the ramp.
// Keep the upper end exclusive to match partition_point at hard stops.
fn scan_stops<T>(stops: &[(f32, T)], t: f32, right: &mut usize) {
    if stops.len() > 2 && !((*right == 1 || stops[*right - 1].0 <= t) && (*right + 1 == stops.len() || t < stops[*right].0)) {
        *right = stops.partition_point(|(p, _)| *p <= t).clamp(1, stops.len() - 1);
    }
}

fn path_ramp(g: &filmcraft_project::graphic::VectorGradient) -> impl Fn(f32, f32, &mut [usize; 2]) -> [f32; 4] + Sync + '_ {
    let table = Transfer::shared();
    // Shape gradients interpolate encoded samples (AEP fixture 481).
    // Convert the result before compositing into the linear framebuffer.
    let [dx, dy] = g.axis;
    let inv = 1. / (dx * dx + dy * dy);
    let aligned = g.stops.len() == g.alpha_stops.len() && g.stops.iter().zip(&g.alpha_stops).all(|(c, a)| c.0.to_bits() == a.0.to_bits());
    move |x: f32, y: f32, pair: &mut [usize; 2]| {
        let (x, y) = (x - g.origin[0], y - g.origin[1]);
        let t = if g.radial { ((x * x + y * y) * inv).sqrt() } else { (x * dx + y * dy) * inv };
        scan_stops(&g.stops, t, &mut pair[0]);
        let (a, b, u) = stop_pair(&g.stops, pair[0], t);
        let at = |j: usize| a[j] * (1. - u) + b[j] * u;
        let (left, right, f) = if aligned {
            (&g.alpha_stops[pair[0] - 1].1, &g.alpha_stops[pair[0]].1, u)
        } else {
            scan_stops(&g.alpha_stops, t, &mut pair[1]);
            stop_pair(&g.alpha_stops, pair[1], t)
        };
        let alpha = (left * (1. - f) + right * f) * g.opacity;
        let color = |j| Transfer::sample(&table.decode, at(j).clamp(0., 1.)) * alpha;
        [color(0), color(1), color(2), alpha]
    }
}

#[test]
fn gradient_scan_matches_independent_stop_searches() {
    use filmcraft_project::graphic::VectorGradient;
    let table = Transfer::shared();
    for radial in [false, true] {
        for positions in [vec![0., 1.], vec![0., 0.25, 0.25, 1.]] {
            for alpha in [positions.clone(), vec![0., 0.125, 0.625, 0.875], vec![0., 1.]] {
                let g = VectorGradient {
                    origin: [1., 2.],
                    axis: [8., 0.],
                    radial,
                    stops: positions.iter().enumerate().map(|(i, &t)| (t, [0.2 * i as f32, 1. - t, 0.34, 1.])).collect(),
                    alpha_stops: alpha.iter().enumerate().map(|(i, &t)| (t, 0.25 * i as f32)).collect(),
                    opacity: 0.83,
                };
                let sample = path_ramp(&g);
                let mut pair = [1; 2];
                // Cross the hard edge in both directions, then jump over
                // several intervals as happens between covered pixels.
                for i in (-1024..1024).chain((-1024..1024).rev()).chain([300, -160, 128, 0, 950]) {
                    let dx = i as f32 / 64.;
                    let t = if radial { dx.abs() / 8. } else { dx / 8. };
                    let (a, b, u) = stop_interval(&g.stops, t);
                    let (left, right, v) = stop_interval(&g.alpha_stops, t);
                    let opacity = (left * (1. - v) + right * v) * g.opacity;
                    let rgb = |j: usize| Transfer::sample(&table.decode, (a[j] * (1. - u) + b[j] * u).clamp(0., 1.)) * opacity;
                    let expected = [rgb(0), rgb(1), rgb(2), opacity];
                    assert_eq!(sample(dx + 1., 2., &mut pair).map(f32::to_bits), expected.map(f32::to_bits));
                }
            }
        }
    }
}

/// Paint `grad` through `msk`. 0° runs left to right across `lb` in layer space; the angle is
/// clockwise on screen and turns with `inv` (the device→layer transform).
fn over_linear_gradient(px: &mut [f32], msk: &Mask, grad: &LinearGradient, lb: [f32; 4], inv: &Xform, origin: (i32, i32)) {
    if msk.w == 0 {
        return;
    }
    let (cx, cy) = ((lb[0] + lb[2]) * 0.5, (lb[1] + lb[3]) * 0.5);
    let (sin, cos) = grad.angle.to_radians().sin_cos();
    let (ax, ay) = (cos, sin);
    let corners = [(lb[0], lb[1]), (lb[2], lb[1]), (lb[0], lb[3]), (lb[2], lb[3])];
    let half = corners.iter().map(|(x, y)| ((x - cx) * ax + (y - cy) * ay).abs()).fold(1e-3_f32, f32::max);
    let linear = linear_ramp(grad.start, grad.end);
    let table = grad.encoded.then(Transfer::shared);
    let ramp = |t: f32| {
        let Some(table) = table else { return linear(t) };
        let mix = |i: usize| (grad.start[i] * (1. - t) + grad.end[i] * t).clamp(0., 1.);
        let alpha = mix(3);
        let channel = |i| Transfer::sample(&table.decode, mix(i)) * alpha;
        [channel(0), channel(1), channel(2), alpha]
    };
    let path = grad.vector.as_ref().filter(|g| g.stops.len() >= 2 && g.alpha_stops.len() >= 2).map(path_ramp);
    let center = 1.0 - grad.offset / 50.0;
    // Gradients do more work per pixel than solid ink.
    paint_rows(px, msk, 64 * 1024, |row, dest, mrow| {
        let py = origin.1 as f32 + row as f32 + 0.5;
        let mut pair = [1; 2];
        for (col, (p, &cov)) in dest.as_chunks_mut::<4>().0.iter_mut().zip(mrow).enumerate() {
            if cov <= 0.0 {
                continue;
            }
            let (lx, ly) = apply(inv, origin.0 as f32 + col as f32 + 0.5, py);
            let c = if let Some(f) = &path {
                f(lx, ly, &mut pair)
            } else {
                let t = match grad.radial {
                    Some([x, y, r]) => {
                        let (dx, dy) = (lx - lb[0] - x, ly - lb[1] - y);
                        (dx * dx + dy * dy).sqrt() / r
                    }
                    None => ((((lx - cx) * ax + (ly - cy) * ay) / half) + center) * 0.5,
                };
                ramp(t.clamp(0., 1.))
            };
            let k = 1.0 - c[3] * cov;
            for i in 0..4 {
                p[i] = c[i] * cov + p[i] * k;
            }
        }
    });
}

#[test]
fn local_fills_match_parallel_rows_over_partial_coverage() {
    let mut mask = Mask::new(513, 519);
    for (i, c) in mask.a.iter_mut().enumerate() {
        *c = [0., 1., 0.17, 0.65, 0.95][i % 5];
    }
    let grad = LinearGradient {
        start: [0.9, 0.1, 0.3, 0.4],
        end: [0.2, 0.7, 0.4, 0.9],
        angle: 46.,
        offset: 22.,
        radial: Some([200., 180., 260.]),
        encoded: true,
        vector: None,
    };
    let paint = |m: &Mask, top: i32| {
        let mut px = vec![0.125; 4 * m.a.len()];
        over_mask(&mut px, m, [0.3, 0.2, 0.1, 0.75]);
        over_linear_gradient(&mut px, m, &grad, [0., 0., 500., 500.], &[1., 0.2, -0.1, 1., 3., 6.], (-17, top));
        px
    };
    let full = paint(&mask, 0);
    for y in [0, 173, 470] {
        let mut strip = Mask::new(mask.w, 49);
        let range = y * mask.w..(y + strip.h) * mask.w;
        strip.a.copy_from_slice(&mask.a[range.clone()]);
        let local = paint(&strip, y as i32);
        assert!(local.iter().any(|v| *v > 0.125));
        assert!(local == full[4 * range.start..4 * range.end]);
    }
}

/// The style runs that own at least one glyph or decoration (run 0, the base style, always counts).
/// Runs without any cannot paint, so they must not cost a colour group and its full-size mask.
fn used_runs(layout: &Layout) -> Vec<bool> {
    let mut used = vec![false; layout.glyphs.iter().map(|g| g.run).chain(layout.underline_runs.iter().copied()).max().map_or(1, |m| m as usize + 1)];
    used[0] = true;
    for r in layout.glyphs.iter().map(|g| g.run).chain(layout.underline_runs.iter().copied()) {
        used[r as usize] = true;
    }
    used
}

/// Most colour groups (each a full-size mask and a pass over it) painted for one layer: about a
/// billion pixel visits. Groups past it are not painted.
fn max_groups(cover: &Mask) -> usize {
    ((1usize << 30) / cover.w.saturating_mul(cover.h).max(1)).max(1)
}

/// Group text runs by their effective colour, including unstyled text (run 0). Only `used` runs
/// are grouped, at most `max` groups.
fn color_groups(color: [f32; 4], overrides: &[Option<[f32; 4]>], used: &[bool], max: usize) -> Vec<([f32; 4], Vec<u16>)> {
    let mut groups: Vec<([f32; 4], Vec<u16>)> = Vec::new();
    let mut index: HashMap<[u32; 4], usize> = HashMap::new();
    for (r, col) in std::iter::once(color).chain(overrides.iter().map(|c| c.unwrap_or(color))).enumerate() {
        let Ok(run) = u16::try_from(r) else { break };
        if !used.get(r).copied().unwrap_or(false) {
            continue;
        }
        match index.get(&col.map(f32::to_bits)) {
            Some(&g) => groups[g].1.push(run),
            None if groups.len() < max => {
                index.insert(col.map(f32::to_bits), groups.len());
                groups.push((col, vec![run]));
            }
            None => {}
        }
    }
    groups
}

// A slight optical weight adjustment for fitted outline type. Keep
// fully covered pixels, empty pixels and paint opacity unchanged.
fn fitted_coverage(mask: &mut Mask) {
    for c in &mut mask.a {
        // Taper the correction in partially filled samples. Near the
        // middle of the edge both paint and transparency are visible.
        // Retain the endpoint slopes and the midpoint optical bias.
        let phase = 1. - 2. * *c;
        let weight = 0.05 + 0.4 * phase * (1. - 2. * *c * (1. - *c));
        *c += weight * *c * (1. - *c);
    }
}

#[test]
fn fitted_coverage_retains_solid_and_empty_pixels() {
    let mut m = Mask::new(3, 1);
    m.a.copy_from_slice(&[0., 0.5, 1.]);
    fitted_coverage(&mut m);
    assert_eq!(m.a, [0., 0.5125, 1.]);
    let mut ramp = Mask::new(257, 1);
    for (i, v) in ramp.a.iter_mut().enumerate() {
        *v = i as f32 / 256.;
    }
    fitted_coverage(&mut ramp);
    assert!(ramp.a.windows(2).all(|v| v[0] < v[1]));
    assert!(ramp.a[32] > 0.125 && ramp.a[224] < 0.875);
}

// The base outline and any animated colour runs must use the same
// coverage grid, even when an opacity selector splits a word into runs.
fn fill_fitted_outline(path: &filmcraft_text::Path, cover: &mut Mask, mode: GlyphMode, (x, y): (i32, i32)) {
    if mode == GlyphMode::Normal {
        fill_into(path, cover, -x as f32, -y as f32);
        return;
    }
    filmcraft_text::raster::fill_fitted_glyph(path, cover, -x as f32, -y as f32);
    if mode == GlyphMode::SinglePass {
        fitted_coverage(cover);
    }
}

/// Solid fill, one mask per distinct colour when text runs carry their own.
fn paint_solid(
    px: &mut [f32],
    cover: &Mask,
    color: [f32; 4],
    text: Option<(&Layout, GlyphMode)>,
    m: &Xform,
    run_fills: &[Option<[f32; 4]>],
    origin: (i32, i32),
) {
    let Some((layout, mode)) = text.filter(|_| run_fills.iter().any(Option::is_some)) else {
        over_mask(px, cover, premul_linear(color));
        return;
    };
    for (col, runs) in color_groups(color, run_fills, &used_runs(layout), max_groups(cover)) {
        let mut m_run = Mask::new(cover.w, cover.h);
        if mode != GlyphMode::Normal {
            // A selector can introduce fractional opacity on individual
            // glyphs. Use the same outline coordinates as the full run
            // so opening a gap cannot snap all baselines back to pixels.
            let mut path = filmcraft_text::Path::new();
            for r in runs {
                path.extend(&render::layout_path_run(layout, m, Some(r)));
            }
            fill_fitted_outline(&path, &mut m_run, mode, origin);
        } else {
            for r in runs {
                render::draw_run(layout, m, &mut m_run, origin, Some(r));
            }
        }
        over_mask(px, &m_run, premul_linear(col));
    }
}

/// Shared coverage and coordinates for both strokes. Colour groups are rasterised one at a time,
/// keeping memory bounded even when every character has a distinct stroke colour.
struct StrokeCoverage<'a> {
    cover: &'a Mask,
    text: Option<&'a Layout>,
    transform: &'a Xform,
    origin: (i32, i32),
    scale: f32,
    filled: bool,
}

struct StrokeGroup {
    style: StrokeStyle,
    runs: Vec<u16>,
}

struct StrokePlan {
    groups: Vec<StrokeGroup>,
    /// A uniform layer keeps the existing one-mask fast path.
    whole: Option<Mask>,
}

#[test]
fn gradient_shadow_matches_painted_alpha_after_transformation() {
    use filmcraft_project::graphic::VectorGradient;
    let mut cover = Mask::new(7, 3);
    cover.a.fill(1.);
    cover.a[2] = 0.25;
    let transform = [2., 0., 0., 1., 4., 3.];
    let stroke = StrokeCoverage { cover: &cover, text: None, transform: &transform, origin: (4, 3), scale: 1., filled: true };
    for radial in [false, true] {
        let vector = VectorGradient {
            origin: [0.25, 0.5],
            axis: [3., 0.],
            radial,
            stops: vec![(0., [1., 1., 1., 1.]), (1., [1., 0., 0., 1.])],
            alpha_stops: vec![(0., 0.), (0.5, 0.8), (1., 1.)],
            opacity: 0.5,
        };
        let shadow = stroke.path_shadow(&[], &vector).unwrap();
        assert_eq!(shadow.a[0], 0.);
        assert!((shadow.a[6] - 0.5).abs() < 1e-6);
        let grad = LinearGradient { start: [1.; 4], end: [1.; 4], angle: 0., offset: 0., radial: None, encoded: true, vector: Some(vector) };
        let mut pixels = vec![0.; 4 * cover.a.len()];
        over_linear_gradient(&mut pixels, &cover, &grad, [0., 0., 7., 3.], &invert_xform(&transform).unwrap(), stroke.origin);
        for (p, a) in pixels.as_chunks::<4>().0.iter().zip(&shadow.a) {
            assert!((p[3] - a).abs() < 1e-6);
        }
    }
}

impl StrokeCoverage<'_> {
    // The shadow of a painted path depends on the gradient's sampled
    // alpha. Keep layer opacity and ancestor mattes outside this pass.
    fn path_shadow(&self, strokes: &[StrokePlan], g: &filmcraft_project::graphic::VectorGradient) -> Option<Mask> {
        if self.cover.w == 0 || g.stops.len() < 2 || g.alpha_stops.len() < 2 || (self.filled && g.opacity == 1. && g.alpha_stops.iter().all(|v| v.1 == 1.)) {
            return None;
        }
        let inv = invert_xform(self.transform)?;
        let sample = path_ramp(g);
        let mut mask = self.cover.clone();
        let origin = self.origin;
        mask.a.par_chunks_mut(mask.w).enumerate().for_each(|(y, row)| {
            let mut pair = [1; 2];
            for (x, a) in row.iter_mut().enumerate() {
                if *a > 0. {
                    let (lx, ly) = apply(&inv, origin.0 as f32 + x as f32 + 0.5, origin.1 as f32 + y as f32 + 0.5);
                    *a *= sample(lx, ly, &mut pair)[3];
                }
            }
        });
        // Alpha of a source-over stack is independent of color order.
        for stroke in strokes {
            self.visit(
                stroke,
                |_| true,
                |outline, style| {
                    for (a, b) in mask.a.iter_mut().zip(&outline.a) {
                        *a += (1. - *a) * b * style.color[3];
                    }
                },
            );
        }
        Some(mask)
    }

    // A single, uniform outer stroke already contains the entire fill.
    // Inner strokes never cover more than the filled source. Reuse these
    // planes until a clip or mixed paint actually needs a mutable union.
    fn shadow_source<'a>(&'a self, strokes: &'a [StrokePlan]) -> std::borrow::Cow<'a, Mask> {
        use std::borrow::Cow;
        if strokes.is_empty() && self.filled {
            return Cow::Borrowed(self.cover);
        }
        if let [stroke] = strokes
            && let [group] = stroke.groups.as_slice()
            && group.style.active()
            && let Some(whole) = &stroke.whole
        {
            if !self.filled || stroke_kind(group.style.kind) == StrokeKind::Outer {
                return Cow::Borrowed(whole);
            }
            if stroke_kind(group.style.kind) == StrokeKind::Inner {
                return Cow::Borrowed(self.cover);
            }
        }
        let mut source = if self.filled { self.cover.clone() } else { Mask::new(self.cover.w, self.cover.h) };
        for stroke in strokes {
            self.visit(stroke, |_| true, |mask, _| source.max_with(mask));
        }
        Cow::Owned(source)
    }

    fn mask(&self, source: &Mask, stroke: &StrokeStyle) -> Mask {
        let mut sm = mask::stroke(source, stroke.width * self.scale, stroke_kind(stroke.kind));
        // Outer coverage includes the glyph for a seamless fill. With Fill off, retain only
        // the ring outside all glyphs, including neighbours with another stroke colour.
        if !self.filled && stroke.kind != 1 && stroke.kind != 2 {
            sm.a.iter_mut().zip(&self.cover.a).for_each(|(v, c)| *v = v.min(1.0 - c));
        }
        sm
    }

    fn prepare(&self, stroke: &Stroke) -> StrokePlan {
        if self.text.is_none() || stroke.runs.iter().all(|s| *s == stroke.style) {
            return StrokePlan { groups: vec![StrokeGroup { style: stroke.style, runs: Vec::new() }], whole: Some(self.mask(self.cover, &stroke.style)) };
        }
        let mut groups: Vec<StrokeGroup> = Vec::new();
        let used = self.text.map(used_runs).unwrap_or_default();
        let max = max_groups(self.cover);
        for (r, style) in std::iter::once(stroke.style).chain(stroke.runs.iter().copied()).enumerate() {
            let Ok(run) = u16::try_from(r) else { break };
            if !style.active() || !used.get(r).copied().unwrap_or(false) {
                continue;
            }
            match groups.iter().position(|g| g.style == style) {
                Some(g) => groups[g].runs.push(run),
                None if groups.len() < max => groups.push(StrokeGroup { style, runs: vec![run] }),
                None => {}
            }
        }
        StrokePlan { groups, whole: None }
    }

    /// Visit one coverage mask at a time, grouping independently of unrelated fill/font runs.
    fn visit(&self, plan: &StrokePlan, keep: impl Fn(u32) -> bool, mut paint: impl FnMut(&Mask, StrokeStyle)) {
        for group in &plan.groups {
            if !group.style.active() || !keep(group.style.kind) {
                continue;
            }
            if let Some(whole) = &plan.whole {
                paint(whole, group.style);
                continue;
            }
            let Some(layout) = self.text else { continue };
            let mut coverage = Mask::new(self.cover.w, self.cover.h);
            for &run in &group.runs {
                render::draw_run(layout, self.transform, &mut coverage, self.origin, Some(run));
            }
            paint(&self.mask(&coverage, &group.style), group.style);
        }
    }
}

/// Gradient for runs that have no fill of their own; runs with a fill stay that solid colour.
struct MixedGradient<'a> {
    px: &'a mut [f32],
    cover: &'a Mask,
    grad: &'a LinearGradient,
    bounds: [f32; 4],
    inverse: &'a Xform,
    origin: (i32, i32),
    layout: &'a Layout,
    transform: &'a Xform,
    run_fills: &'a [Option<[f32; 4]>],
}

fn paint_mixed_gradient(input: MixedGradient<'_>) {
    let MixedGradient { px, cover, grad, bounds, inverse, origin, layout, transform, run_fills } = input;
    let mut grad_mask = Mask::new(cover.w, cover.h);
    render::draw_run(layout, transform, &mut grad_mask, origin, Some(0));
    let mut solids: Vec<([f32; 4], Vec<u16>)> = Vec::new();
    let used = used_runs(layout);
    let max = max_groups(cover);
    for (i, fill) in run_fills.iter().enumerate() {
        let Ok(run) = u16::try_from(i + 1) else { break };
        if !used.get(i + 1).copied().unwrap_or(false) {
            continue; // owns no glyph: nothing to paint
        }
        if let Some(col) = fill {
            match solids.iter().position(|g| g.0 == *col) {
                Some(g) => solids[g].1.push(run),
                None if solids.len() < max => solids.push((*col, vec![run])),
                None => {}
            }
        } else {
            render::draw_run(layout, transform, &mut grad_mask, origin, Some(run));
        }
    }
    over_linear_gradient(px, &grad_mask, grad, bounds, inverse, origin);
    for (col, runs) in solids {
        let mut m_run = Mask::new(cover.w, cover.h);
        for r in runs {
            render::draw_run(layout, transform, &mut m_run, origin, Some(r));
        }
        over_mask(px, &m_run, premul_linear(col));
    }
}

/// Rasterise one layer with layer→device transform `m`, clipped to a `cw`×`ch` canvas.
pub fn raster_layer(spec: &LayerSpec, m: &Xform, cw: usize, ch: usize) -> Option<LayerRaster> {
    raster_masked(spec, m, cw, ch, (&[], m), None, GlyphMode::Normal)
}

fn stroke_extent(spec: &LayerSpec) -> f32 {
    spec.appearance
        .strokes
        .iter()
        .flat_map(|stroke| std::iter::once(stroke.style).chain(stroke.runs.iter().copied()))
        .filter(StrokeStyle::active)
        .map(|stroke| {
            if stroke.kind == 2 {
                0.0
            } else if stroke.kind == 1 {
                stroke.width / 2.0
            } else {
                stroke.width
            }
        })
        .fold(0.0f32, f32::max)
}

// Native closed shape contours are stored as the first track. Use the
// path itself for coverage and strokes, leaving subsequent mattes intact.
fn shape_geometry<'a>(sh: &ShapeProps, m: &Xform, masks: &'a [native_mask::Sample]) -> ([f32; 4], Option<filmcraft_text::Path>, &'a [native_mask::Sample]) {
    let (path, rest) = match masks.split_first() {
        Some((first, rest)) if first.outline => (first.path(&[1., 0., 0., 1., 0., 0.]), rest),
        _ => (shape_path(sh), masks),
    };
    let (x, y, r, b) = path.bounds().unwrap_or_default();
    ([x, y, r, b], Some(path.transformed(m)), rest)
}

// Integrate a periodic strip over one device pixel in layer coordinates.
// The intersection of two lines is painted once even with translucent ink.
fn grid_sampler(
    grid: &filmcraft_project::graphic::GridPaint,
    inv: Xform,
    lb: [f32; 4],
    origin: (i32, i32),
    size: (usize, usize),
) -> impl Fn(usize, usize) -> f32 + Sync + use<> {
    let line = |axis: usize| {
        let period = grid.cell[axis];
        let width = grid.border.min(period);
        let offset = grid.anchor[axis] + lb[axis];
        let footprint = inv[axis].hypot(inv[axis + 2]).max(1e-6);
        let integral = move |x: f32| {
            let n = (x / period).floor();
            n * width + (x - n * period).clamp(0., width)
        };
        move |v: f32| {
            if width == 0. {
                return 0.;
            }
            let x = (v - offset) + (width - footprint) * 0.5;
            ((integral(x + footprint) - integral(x)) / footprint).clamp(0., 1.)
        }
    };
    let (horizontal, vertical) = (line(1), line(0));
    // A shear leaves one family of parallel lines axis-aligned. Integrate
    // that family only once per row or column even when the other moves.
    let bounded = size.0.max(size.1) <= 65536;
    let cols = (bounded && inv[2] == 0.).then(|| (0..size.0).map(|x| 1. - vertical(apply(&inv, origin.0 as f32 + x as f32 + 0.5, 0.).0)).collect::<Vec<_>>());
    let rows = (bounded && inv[1] == 0.).then(|| (0..size.1).map(|y| 1. - horizontal(apply(&inv, 0., origin.1 as f32 + y as f32 + 0.5).1)).collect::<Vec<_>>());
    move |x: usize, y: usize| {
        let (u, v) = apply(&inv, origin.0 as f32 + x as f32 + 0.5, origin.1 as f32 + y as f32 + 0.5);
        let h = rows.as_ref().map_or_else(|| 1. - horizontal(v), |r| r[y]);
        let v = cols.as_ref().map_or_else(|| 1. - vertical(u), |c| c[x]);
        1. - h * v
    }
}

// A solid clipped grid does not need an intermediate line mask. Skip
// fully masked pixels and keep the same rounding order as over_mask,
// native_mask::finish and the final opacity pass.
fn paint_grid<'a>(
    cover: impl Fn(usize) -> &'a [f32] + Sync,
    clip: &Mask,
    color: [f32; 4],
    opacity: f32,
    sample: impl Fn(usize, usize) -> f32 + Sync,
) -> Vec<f32> {
    let w = clip.w;
    let mut out = vec![0.; clip.a.len() * 4];
    let ink = premul_linear(color);
    if w == 0 || ink[3] <= 0. {
        return out;
    }
    out.par_chunks_mut(w * 4).enumerate().for_each(|(y, row)| {
        let start = y * w;
        let alpha = &clip.a[start..start + w];
        let coverage = cover(y);
        // A moving matte may reveal only a small region of a full HD
        // grid. Test whole spans of exact zeroes before touching pixels.
        const BLOCK: usize = 32;
        for (index, pixels) in row.as_chunks_mut::<4>().0.chunks_mut(BLOCK).enumerate() {
            let left = index * BLOCK;
            let span = &alpha[left..left + pixels.len()];
            if span.len() == BLOCK && span.iter().fold(0u32, |bits, a| bits | a.to_bits()) == 0 {
                continue;
            }
            for (offset, p) in pixels.iter_mut().enumerate() {
                let x = left + offset;
                if alpha[x] > 0. && coverage[x] > 0. {
                    let a = coverage[x] * sample(x, y);
                    if a > 0. {
                        *p = ink.map(|c| c * a * alpha[x] * opacity.min(1.));
                    }
                }
            }
        }
    });
    out
}

fn raster_window(bb: [f32; 4], margin: f32, cw: usize, ch: usize) -> Option<(i32, i32, usize, usize)> {
    let x0 = bb[0].floor().max(-margin) as i32;
    let y0 = bb[1].floor().max(-margin) as i32;
    let x1 = bb[2].ceil().min(cw as f32 + margin) as i32;
    let y1 = bb[3].ceil().min(ch as f32 + margin) as i32;
    if x1 <= x0 || y1 <= y0 || x1 <= 0 || y1 <= 0 || x0 >= cw as i32 || y0 >= ch as i32 {
        return None;
    }
    let (w, h) = ((x1 - x0) as usize, (y1 - y0) as usize);
    if w * h > 64 << 20 {
        return None;
    }
    Some((x0, y0, w, h))
}

fn layer_cover(text: Option<&Layout>, shape: Option<&filmcraft_text::Path>, m: &Xform, (x0, y0): (i32, i32), (w, h): (usize, usize)) -> Mask {
    let mut cover = Mask::new(w, h);
    if let Some(l) = text {
        render::draw(l, m, &mut cover, (x0, y0));
    }
    if let Some(p) = shape {
        fill_into(p, &mut cover, -x0 as f32, -y0 as f32);
    }
    cover
}

fn raster_masked(
    spec: &LayerSpec,
    m: &Xform,
    cw: usize,
    ch: usize,
    (masks, mask_matrix): (&[native_mask::Sample], &Xform),
    light: Option<Lighting>,
    glyph_mode: GlyphMode,
) -> Option<LayerRaster> {
    // The first outline supplies geometry. Its group alpha belongs on
    // the completed shape, including strokes outside the filled path.
    let group_alpha = masks.first().filter(|s| s.outline && matches!(spec.content, LayerContent::Shape(_))).map_or(1., |s| s.opacity);
    let layer_opacity = spec.transform.opacity * group_alpha;
    if !spec.enabled || layer_opacity <= 0.0 {
        return None;
    }
    let s = xform_scale(m).max(1e-6);
    let ap = &spec.appearance;
    let (text, lb, shape, masks) = match &spec.content {
        LayerContent::Text(t) => {
            let l = text_layout(t);
            if l.glyphs.is_empty() && l.underlines.is_empty() && ap.background.is_none() {
                return None;
            }
            let bounds = l.bounds;
            (Some(l), bounds, None, masks)
        }
        LayerContent::Shape(sh) => {
            let (bounds, shape, rest) = shape_geometry(sh, m, masks);
            (None, bounds, shape, rest)
        }
    };
    let stroke_out = stroke_extent(spec);
    let overhang = text.as_ref().map_or(0.0, |l| l.glyphs.iter().map(|g| g.size).fold(0.0f32, f32::max) * 0.35);
    let mut bb = bbox_of(m, lb, overhang + stroke_out + 2.0 / s);
    if let Some((_, pad, _)) = ap.background {
        bb = union(bb, bbox_of(m, lb, pad + 1.0 / s));
    }
    // Large masked solids often contribute a small piece of a panel.
    // Crop before allocating coverage or shading the full underlying
    // shape. Keep an antialias guard band and original gradient space.
    let uncut = bb;
    if shape.is_some() && light.is_none() && ap.strokes.is_empty() {
        bb = clipped_shape_window(bb, masks, mask_matrix);
    }
    let mut shadow_dev = (0.0f32, 0.0f32);
    if let Some(sh) = &ap.shadow {
        // the offset is in layer space, so it turns and scales with the layer
        shadow_dev = (m[0] * sh.offset.0 + m[2] * sh.offset.1, m[1] * sh.offset.0 + m[3] * sh.offset.1);
        // Shadow input is clipped before spreading. Reserve the full support
        // of all three rounded box radii even for a narrow source.
        let sigma = sh.blur * s / 3.;
        let support = if bb == uncut || sigma < 0.3 { 0. } else { 3. * (sigma * sigma + 1.).sqrt().round() };
        let grow = sh.size * s + (sh.blur * s).max(support) + 2.0;
        bb = union(bb, [bb[0] + shadow_dev.0 - grow, bb[1] + shadow_dev.1 - grow, bb[2] + shadow_dev.0 + grow, bb[3] + shadow_dev.1 + grow]);
    }
    let spread = light.and_then(|v| v.glow).map_or(0., |g| g.spread(s));
    let radial = light.and_then(|v| v.radial);
    if let Some(r) = radial {
        bb = union(bb, r.bounds(bb));
    }
    bb = [bb[0] - spread, bb[1] - spread, bb[2] + spread, bb[3] + spread];
    // clip to the canvas, keeping enough margin for blur to read content just outside it
    let margin = spread
        + radial.map_or(0., |r| r.pad())
        + ap.shadow.as_ref().map_or(2.0, |sh| (sh.blur + sh.size) * s + shadow_dev.0.abs().max(shadow_dev.1.abs()) + 2.0);
    let (x0, y0, w, h) = raster_window(bb, margin, cw, ch)?;
    // Only plain grid passes leave the mask untouched and return before
    // shadows or finishing. Geometry and paint still belong to each pass.
    let grid_pass = ap.grid.as_ref().zip(ap.fill).filter(|_| {
        !masks.is_empty()
            && shape.is_some()
            && ap.strokes.is_empty()
            && ap.shadow.is_none()
            && ap.gradient.is_none()
            && ap.background.is_none()
            && light.is_none()
    });
    let window = (x0, y0, w, h);
    stage_d::record(stage_d::Field::Area, (w * h) as u64);
    let clip = if masks.is_empty() || grid_pass.is_some() { None } else { Some(mask_reuse::compute(masks, mask_matrix, window)?) };
    if let Some((grid, color)) = grid_pass {
        let alpha = mask_reuse::grid(masks, mask_matrix, window)?;
        let coverage_time = stage_d::timer(stage_d::Field::Coverage);
        // The clip and the carrier shape are independent. Reuse only
        // the geometry, still sampling each grid's own lines and ink.
        let path = shape.as_ref()?;
        let rows = filmcraft_text::raster::RectangleRows::new(path, w, h, -(x0 as f32), -(y0 as f32));
        let plane = rows.is_none().then(|| mask_reuse::carrier(path, window));
        let plane = plane.as_deref();
        let cover = |y| match &rows {
            Some(rows) => rows.row(y),
            None => &plane.unwrap().a[y * w..(y + 1) * w],
        };
        drop(coverage_time);
        let _grid = stage_d::timer(stage_d::Field::Grid);
        let sample = grid_sampler(grid, invert_xform(m)?, lb, (x0, y0), (w, h));
        let px = paint_grid(cover, &alpha, color, layer_opacity, sample);
        return Some(LayerRaster { encoded_over: false, blend: Blend::Normal, x: x0, y: y0, img: Image { w, h, px } });
    }
    let coverage_time = stage_d::timer(stage_d::Field::Coverage);
    let mut under = None;
    // Fitted animated rows use their outline centers for reflow. The
    // ordinary glyph cache snaps baselines to whole pixels, which loses
    // the fractional displacement each time a substitution changes.
    let subpixel = glyph_mode != GlyphMode::Normal && text.as_deref().is_some_and(|l| l.glyphs.len() <= 128 && l.lines.len() == 1);
    let mut cover = if subpixel && let Some(l) = text.as_deref() {
        let path = render::layout_path(l, m);
        let mut mask = Mask::new(w, h);
        fill_fitted_outline(&path, &mut mask, glyph_mode, (x0, y0));
        mask
    } else {
        layer_cover(text.as_deref(), shape.as_ref(), m, (x0, y0), (w, h))
    };
    drop(coverage_time);
    if let Some(grid) = &ap.grid {
        let _grid = stage_d::timer(stage_d::Field::Grid);
        let sample = grid_sampler(grid, invert_xform(m)?, lb, (x0, y0), (w, h));
        cover.a.par_chunks_mut(w).enumerate().for_each(|(y, row)| {
            for (x, c) in row.iter_mut().enumerate() {
                if *c > 0. {
                    *c *= sample(x, y);
                }
            }
        });
    }
    let strokes_time = stage_d::timer(stage_d::Field::Stroke);
    let stroke_cover = StrokeCoverage { cover: &cover, text: text.as_deref(), transform: m, origin: (x0, y0), scale: s, filled: ap.fill.is_some() };
    let strokes: Vec<_> = ap.strokes.iter().map(|stroke| stroke_cover.prepare(stroke)).collect();
    drop(strokes_time);
    let outer = |k: u32| k != 1 && k != 2;
    let bg = ap.background.map(|(c, pad, r)| {
        let p = filmcraft_text::Path::round_rect(lb[0] - pad, lb[1] - pad, lb[2] + pad, lb[3] + pad, r).transformed(m);
        let mut bm = Mask::new(w, h);
        fill_into(&p, &mut bm, -x0 as f32, -y0 as f32);
        (bm, c)
    });
    let mut px = vec![0.0f32; w * h * 4];
    if let Some(sh) = &ap.shadow {
        let _shadow = stage_d::timer(stage_d::Field::Shadow);
        let mut u = ap
            .gradient
            .as_ref()
            .and_then(|g| g.vector.as_ref())
            .and_then(|g| stroke_cover.path_shadow(&strokes, g))
            .map(std::borrow::Cow::Owned)
            .unwrap_or_else(|| stroke_cover.shadow_source(&strokes));
        if let Some((bm, _)) = &bg {
            u.to_mut().max_with(bm);
        }
        if let Some(alpha) = &clip {
            for (a, b) in u.to_mut().a.iter_mut().zip(&alpha.a) {
                *a *= b;
            }
        }
        stage_d::shadow(&u, sh.size * s, shadow_dev, sh.blur * s / 3.);
        if sh.size > 0.0 {
            u = std::borrow::Cow::Owned(mask::stroke(&u, sh.size * s, StrokeKind::Outer));
        }
        static SHADOW_OPT: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| std::env::var_os("FILMCRAFT_DISABLE_SHADOW_OPT").as_deref() != Some(std::ffi::OsStr::new("1")));
        let (dx, dy) = (shadow_dev.0.round() as i32, shadow_dev.1.round() as i32);
        let u = shift_shadow(u, dx, dy, *SHADOW_OPT);
        let blur_time = stage_d::timer(stage_d::Field::Blur);
        let u = mask::blur_owned(u, sh.blur * s / 3.);
        drop(blur_time);
        if clip.is_some() && !sh.only {
            under = Some((u, premul_linear(sh.color)));
        } else {
            first_shadow(&mut px, &u, premul_linear(sh.color), *SHADOW_OPT);
        }
        if sh.only {
            let opacity = layer_opacity;
            if opacity < 1.0 {
                px.iter_mut().for_each(|v| *v *= opacity);
            }
            return Some(LayerRaster { encoded_over: false, blend: Blend::Normal, x: x0, y: y0, img: Image { w, h, px } });
        }
    }
    if let Some((bm, c)) = &bg {
        over_mask(&mut px, bm, premul_linear(*c));
    }
    let fill_time = stage_d::timer(stage_d::Field::Fill);
    // outer strokes sit under the fill; centre and inner strokes are drawn over it
    for stroke in strokes.iter().rev() {
        stroke_cover.visit(stroke, outer, |sm, style| over_mask(&mut px, sm, premul_linear(style.color)));
    }
    let run_fills: Vec<Option<[f32; 4]>> = match &spec.content {
        LayerContent::Text(t) => t.runs.iter().map(|(_, s)| s.fill).collect(),
        _ => Vec::new(),
    };
    if let Some(grad) = &ap.gradient
        && let Some(inv) = invert_xform(m)
    {
        if run_fills.iter().any(Option::is_some)
            && let Some(layout) = &text
        {
            paint_mixed_gradient(MixedGradient {
                px: &mut px,
                cover: &cover,
                grad,
                bounds: lb,
                inverse: &inv,
                origin: (x0, y0),
                layout,
                transform: m,
                run_fills: &run_fills,
            });
        } else {
            over_linear_gradient(&mut px, &cover, grad, lb, &inv, (x0, y0));
        }
    } else if let Some(c) = ap.fill {
        paint_solid(&mut px, &cover, c, text.as_deref().map(|layout| (layout, if subpixel { glyph_mode } else { GlyphMode::Normal })), m, &run_fills, (x0, y0));
    }
    for stroke in strokes.iter().rev() {
        stroke_cover.visit(stroke, |k| !outer(k), |sm, style| over_mask(&mut px, sm, premul_linear(style.color)));
    }
    // A partially transparent swatch or range selector changes the paint,
    // not the contour. Retain geometric coverage for those color passes so
    // fading a letter does not also darken its fully covered interior.
    let separate_coverage = glyph_mode == GlyphMode::Displaced && (ap.fill.is_some_and(|c| c[3] < 1.) || run_fills.iter().flatten().any(|c| c[3] < 1.));
    drop(fill_time);
    let _finish = stage_d::timer(stage_d::Field::Finish);
    let img = finish_layer(Image { w, h, px }, cover, clip, under, light.map(|g| (g, s, x0, y0)), layer_opacity, (glyph_mode, separate_coverage));
    Some(LayerRaster { encoded_over: false, blend: Blend::Normal, x: x0, y: y0, img })
}

fn finish_layer(
    image: Image,
    mut cover: Mask,
    clip: Option<Mask>,
    under: Option<(Mask, [f32; 4])>,
    light: Option<(Lighting, f32, i32, i32)>,
    op: f32,
    (glyph_mode, separate_coverage): (GlyphMode, bool),
) -> Image {
    let Image { w, h, mut px } = image;
    if let Some(alpha) = clip {
        if separate_coverage {
            for (value, a) in cover.a.iter_mut().zip(&alpha.a) {
                *value *= a;
            }
        }
        native_mask::finish(&mut px, &alpha, under);
    }
    if let Some((light, s, x, y)) = light {
        if let Some(radial) = light.radial {
            let _radial = stage_d::timer(stage_d::Field::Radial);
            radial.paint(&mut px, w, h, x, y);
        }
        if let Some(g) = light.glow {
            let _glow = stage_d::timer(stage_d::Field::Glow);
            g.paint(&mut px, w, h, s);
        }
    }

    if op < 1.0 {
        px.iter_mut().for_each(|v| *v *= op);
    }
    let mut img = Image { w, h, px };
    if glyph_mode == GlyphMode::Displaced {
        filter_displaced_plane::<4>(&mut img.px, w, h);
        if separate_coverage {
            filter_displaced_plane::<1>(&mut cover.a, w, h);
        }
        attenuate_fringe(&mut img, op, separate_coverage.then_some(&cover));
    }
    img
}

/// [`raster_layer`] through a small cache (static titles re-composite without re-rasterising).
pub fn raster_layer_cached(spec: &LayerSpec, m: &Xform, cw: usize, ch: usize) -> Option<Arc<LayerRaster>> {
    cached(spec, m, cw, ch, (&[], m), None, (Blend::Normal, false, None, None, None, GlyphMode::Normal, None))
}

use panel::sweep::Sweep;
#[derive(Clone, Copy, PartialEq, Hash)]
enum GlyphMode {
    Normal,
    Fitted,
    SinglePass,
    Displaced,
}

// Integrate the displaced plane along its horizontal separation axis
// using the bilinear tent over one pixel. Vertical coverage already
// compounds across passes, so avoid spreading it beyond the baseline.
fn filter_displaced_plane<const N: usize>(values: &mut [f32], w: usize, h: usize) {
    if w < 2 || h == 0 {
        return;
    }
    let taps = |prev: f32, value: f32, next: f32| (prev + 6. * value + next) * 0.125;
    let stride = w * N;
    for row in values.chunks_exact_mut(stride) {
        let pixels = row.as_chunks_mut::<N>().0;
        let mut prev = pixels[0];
        for i in 0..w {
            let current = pixels[i];
            let next = pixels[(i + 1).min(w - 1)];
            pixels[i] = std::array::from_fn(|c| taps(prev[c], current[c], next[c]));
            prev = current;
        }
    }
}

// Horizontal displacement exposes a separate outline on a vertical edge.
// At flat horizontal edges the copies coincide. Divide the coverage of
// one rim between the two copies there: (1 - shared)^2 = 1 - coverage.
// Blend towards a softened outside edge as the horizontal gradient rises.
fn fringe_coverage_ratio(coverage: f32, left: f32, right: f32) -> f32 {
    let shared = 1. / (1. + (1. - coverage).sqrt());
    let exposed = 1. + (1. - coverage) * (1. - 2. * coverage);
    shared + (exposed - shared) * fringe_gradient(left, right)
}

// The footprint belongs to the outline, before it is apportioned
// between passes. An exposed rim already has that footprint. On a
// horizontal stroke, distribute the same area to the coincident copies
// instead of sharpening the stroke by splitting raw coverage directly.
fn reconstructed_fringe_ratio(coverage: f32, left: f32, right: f32) -> f32 {
    let exposed = fringe_coverage_ratio(coverage, 0., 1.);
    let area = (coverage * exposed).min(1.);
    let shared = exposed * fringe_coverage_ratio(area, 0., 0.);
    shared + (exposed - shared) * fringe_gradient(left, right)
}

fn fringe_gradient(left: f32, right: f32) -> f32 {
    (2. * (right - left).abs()).min(1.)
}

// The outer contour is reconstructed for alpha, but the displaced paint
// already occupies its own area. Preserve that area in display space,
// then reassociate with the new alpha. A quintic ramp brings the signal
// to rest with zero first and second derivatives at either edge.
// Coincident planes still share their light as well as their coverage.
fn attenuate_fringe(image: &mut Image, opacity: f32, geometry: Option<&Mask>) {
    if opacity <= 0. || image.w == 0 {
        return;
    }
    let w = image.w;
    let transfer = Transfer::shared();
    for (y, row) in image.px.as_chunks_mut::<4>().0.chunks_exact_mut(w).enumerate() {
        let read = |i: usize, p: &[f32; 4]| geometry.map_or_else(|| p[3] / opacity, |mask| mask.a[y * w + i]).clamp(0., 1.);
        let mut coverage = read(0, &row[0]);
        let mut left = coverage;
        for i in 0..w {
            let right = row.get(i + 1).map_or(coverage, |p| read(i + 1, p));
            let p = &mut row[i];
            if p[3] > 0. && coverage > 0. && coverage < 1. {
                let ratio = reconstructed_fringe_ratio(coverage, left, right);
                let gain = coverage * coverage * (3. - 2. * coverage);
                let exposure = fringe_gradient(left, right);
                let rolloff = coverage * coverage * coverage * (10. + coverage * (6. * coverage - 15.));
                let before = p[3];
                let after = before * ratio;
                p[3] = after;
                for v in &mut p[..3] {
                    let shared = *v * gain * ratio;
                    if exposure > 0. && ratio != 1. && *v > 0. && *v <= before {
                        let straight = (*v / before * rolloff).clamp(0., 1.);
                        let encoded = Transfer::sample(&transfer.encode, straight);
                        let exposed = after * Transfer::sample(&transfer.decode, (encoded / ratio).min(1.));
                        *v = shared + exposure * (exposed - shared);
                    } else {
                        *v = shared;
                    }
                }
            }
            left = coverage;
            coverage = right;
        }
    }
}

type PaintPass = (Blend, bool, Option<Overlay>, Option<TextRamp>, Option<panel::Panel>, GlyphMode, Option<Sweep>);
fn cached(
    spec: &LayerSpec,
    m: &Xform,
    cw: usize,
    ch: usize,
    (masks, mask_matrix): (&[native_mask::Sample], &Xform),
    light: Option<Lighting>,
    (blend, encoded_over, overlay, style, panel, glyph_mode, sweep): PaintPass,
) -> Option<Arc<LayerRaster>> {
    let mut hs = std::collections::hash_map::DefaultHasher::new();
    blend.index().hash(&mut hs);
    encoded_over.hash(&mut hs);
    glyph_mode.hash(&mut hs);
    sweep.hash(&mut hs);
    panel.hash(&mut hs);
    if let Some(g) = &style {
        format!("{g:?}").hash(&mut hs);
    }
    overlay.map(|o| (o.mode.index(), o.color.map(f32::to_bits))).hash(&mut hs);
    masks.hash(&mut hs);
    if !masks.is_empty() {
        mask_matrix.map(f32::to_bits).hash(&mut hs);
    }
    if let Some(g) = light {
        format!("{g:?}").hash(&mut hs);
    }
    filmcraft_text::fonts::generation().hash(&mut hs);
    filmcraft_text::fonts::PrivateFonts::cache_key().hash(&mut hs);
    format!("{spec:?}").hash(&mut hs);
    m.iter().for_each(|v| v.to_bits().hash(&mut hs));
    (cw, ch).hash(&mut hs);
    // Bound retained pixels too. A single UHD RGBA-f32 image can use 127 MiB.
    // Two stacked UHD graphics can evict the first layer of the
    // current frame before the next worker can reuse it. Give large
    // preview profiles room for the active layers of both clips.
    let budget = if (cw >= 1920 && ch >= 1080) && option_env!("FILMCRAFT_STACK_CACHE_MIB").and_then(|s| s.parse::<u32>().ok()).is_some_and(|n| n >= 4096) {
        if cw >= 3840 || ch >= 2160 { 1024usize << 20 } else { 768usize << 20 }
    } else {
        384usize << 20
    };
    stage_d::paint(hs.finish(), panel, masks.len());
    raster_cache::get_or_render(hs.finish(), budget, || {
        stage_d::record(stage_d::Field::Miss, 1);
        let mut r = raster_masked(spec, m, cw, ch, (masks, mask_matrix), light, glyph_mode).or_else(|| {
            if !matches!(panel, Some(panel::Panel::BackRail(..))) {
                return None;
            }
            Some(LayerRaster { x: 0, y: 0, img: Image::new(1, 1), blend, encoded_over })
        })?;
        r.blend = blend;
        r.encoded_over = encoded_over;
        if let Some(g) = style {
            let bounds = masks
                .first()
                .filter(|mask| mask.outline)
                .and_then(|mask| mask.path(&[1., 0., 0., 1., 0., 0.]).bounds())
                .map_or_else(|| layer_local_bounds(spec), |(x, y, r, b)| [x, y, r, b]);
            g.apply(&mut r, m, bounds);
        }
        if let Some(overlay) = overlay {
            overlay.apply(&mut r.img);
        }
        if let Some(panel) = panel {
            let _panel = stage_d::timer(stage_d::Field::PanelPaint);
            panel.paint(&mut r, spec, m, masks);
        }
        if let Some(sweep) = sweep {
            let _sweep = stage_d::timer(stage_d::Field::Sweep);
            sweep.paint(&mut r);
        }
        Some(Arc::new(r))
    })
}

/// Over-composite a raster at (`r.x` + `dx`, `r.y` + `dy`) onto `img`.
pub fn composite_raster(img: &mut Image, r: &LayerRaster, dx: i32, dy: i32) {
    let region = [0, 0, img.w as i32, img.h as i32];
    composite_region(img, r, dx, dy, region);
}

// The region is in destination coordinates, clipped to the image.
fn composite_region(img: &mut Image, r: &LayerRaster, dx: i32, dy: i32, [left, top, right, bottom]: [i32; 4]) {
    let (rx, ry) = (r.x + dx, r.y + dy);
    let ys = ry.max(top)..(ry + r.img.h as i32).min(bottom);
    let xs = rx.max(left)..(rx + r.img.w as i32).min(right);
    if ys.is_empty() || xs.is_empty() {
        return;
    }
    let iw = img.w;
    img.px[ys.start as usize * iw * 4..ys.end as usize * iw * 4].par_chunks_mut(iw * 4).enumerate().for_each(|(row_i, row)| {
        let sy = (ys.start + row_i as i32 - ry) as usize;
        composite_row(row, r, sy, rx, xs.clone());
    });
}

// Keep each destination scanline hot through the whole stack. Layer order
// and pixel math stay identical to the single-raster path.
fn compose_rows(img: &mut Image, layers: &[Arc<LayerRaster>], dx: i32, dy: i32, [left, top, right, bottom]: [i32; 4]) {
    if img.px.is_empty() || left >= right || top >= bottom {
        return;
    }
    let stride = img.w * 4;
    img.px[top as usize * stride..bottom as usize * stride].par_chunks_mut(stride).enumerate().for_each(|(i, row)| {
        let y = top + i as i32;
        for r in layers {
            let sy = y - (r.y + dy);
            if sy < 0 || sy >= r.img.h as i32 {
                continue;
            }
            let rx = r.x + dx;
            let xs = rx.max(left)..(rx + r.img.w as i32).min(right);
            if !xs.is_empty() {
                composite_row(row, r, sy as usize, rx, xs);
            }
        }
    });
}
fn composite_row(row: &mut [f32], r: &LayerRaster, sy: usize, rx: i32, xs: std::ops::Range<i32>) {
    let encoded = r.encoded_over.then(Transfer::shared);
    let multiply = (r.blend == Blend::Multiply).then(Transfer::shared);
    // Clip the scanline once so the inner loop does not need two range
    // checks per pixel, even when an animated panel extends off screen.
    let first = (sy * r.img.w + (xs.start - rx) as usize) * 4;
    let source = r.img.px[first..first + xs.len() * 4].as_chunks::<4>().0;
    let destination = row[xs.start as usize * 4..xs.end as usize * 4].as_chunks_mut::<4>().0;
    if r.blend == Blend::Normal && encoded.is_none() {
        for (s, d) in source.iter().zip(destination) {
            if s[3] <= 0. {
                continue;
            }
            let k = 1. - s[3];
            for c in 0..4 {
                d[c] = s[c] + d[c] * k;
            }
        }
        return;
    }
    for (s, d) in source.iter().zip(destination) {
        if s[3] <= 0.0 {
            continue;
        }
        if (s[3] < 1. || r.blend != Blend::Normal) && encoded.is_some_and(|t| t.encoded_over(d, s, r.blend)) {
            continue;
        }
        if r.blend != Blend::Normal && d[3] > 0. {
            if let Some(table) = multiply {
                table.multiply(d, s)
            } else {
                crate::blend::blend_pixel(d, s, r.blend);
            }
            continue;
        }
        let k = 1.0 - s[3];
        for c in 0..4 {
            d[c] = s[c] + d[c] * k;
        }
    }
}

/// Axis-aligned bounds `[x0, y0, x1, y1]` of a layer's content box in canvas pixels.
pub fn layer_bounds(spec: &LayerSpec) -> [f64; 4] {
    let q = layer_quad(spec);
    let mut b = [f64::MAX, f64::MAX, f64::MIN, f64::MIN];
    for p in q {
        b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
    }
    b
}

/// Resolve responsive pins of evaluated layers in place: pinned layers move, shapes pinned on
/// opposite edges resize.
pub fn apply_pins(specs: &mut [LayerSpec], canvas: (u32, u32)) {
    if !specs.iter().any(|s| s.pin.is_some()) {
        return;
    }
    let nodes: Vec<PinNode> = specs
        .iter()
        .map(|s| PinNode { uid: s.uid, pin: s.pin.clone(), bounds: layer_bounds(s), resizable: matches!(s.content, LayerContent::Shape(_)) })
        .collect();
    let out = resolve_pins(&nodes, [0.0, 0.0, canvas.0 as f64, canvas.1 as f64]);
    for ((s, n), b) in specs.iter_mut().zip(&nodes).zip(out) {
        if b == n.bounds {
            continue;
        }
        let (ow, oh) = (n.bounds[2] - n.bounds[0], n.bounds[3] - n.bounds[1]);
        let (nw, nh) = (b[2] - b[0], b[3] - b[1]);
        if let LayerContent::Shape(sh) = &mut s.content {
            let kx = if ow > 1e-9 { nw / ow } else { 1.0 };
            let ky = if oh > 1e-9 { nh / oh } else { 1.0 };
            if (kx - 1.0).abs() > 1e-12 || (ky - 1.0).abs() > 1e-12 {
                sh.size = ((sh.size.0 as f64 * kx) as f32, (sh.size.1 as f64 * ky) as f32);
                sh.points.iter_mut().for_each(|p| *p = [(p[0] as f64 * kx) as f32, (p[1] as f64 * ky) as f32]);
            }
        }
        let now = layer_bounds(s);
        s.transform.position = Vec2::new(s.transform.position.x + b[0] - now[0], s.transform.position.y + b[1] - now[1]);
    }
}

/// Evaluated layers of a graphic clip's effect list at clip time `t`, in paint order, with pins
/// resolved.
pub fn graphic_specs(effects: &[EffectInstance], t: Tick, canvas: (u32, u32)) -> Vec<LayerSpec> {
    let t = group::animation_time(effects, t);
    indexed_specs(effects, t, canvas).1
}

/// The media time at which a graphic clip's layers are read at media time `mt` (Responsive Design
/// – Time), and the clip-relative time and clip length (media time) for rolls.
pub fn graphic_time(item: &TrackItem, mt: Tick) -> (Tick, Tick, Tick) {
    let u = mt - item.source_in;
    let d = Tick((item.duration.0 as f64 * item.speed.abs().max(1e-9)).round() as i64);
    let t = match item.graphic.as_deref() {
        Some(m) if m.has_responsive_time() => remap_time(m, u, d),
        _ => mt,
    };
    (group::animation_time(&item.effects, t), u, d)
}

/// Union of the layers' bounds (with background padding) for rolls and crawls.
fn content_bounds(specs: &[LayerSpec]) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    for s in specs.iter().filter(|s| s.enabled) {
        let mut lb = layer_bounds(s);
        if let Some((_, pad, _)) = s.appearance.background {
            let k = s.transform.scale.x.abs().max(s.transform.scale.y.abs());
            let p = pad as f64 * k;
            lb = [lb[0] - p, lb[1] - p, lb[2] + p, lb[3] + p];
        }
        b = Some(match b {
            Some(a) => [a[0].min(lb[0]), a[1].min(lb[1]), a[2].max(lb[2]), a[3].max(lb[3])],
            None => lb,
        });
    }
    b
}

/// A graphic clip's layers at media time `mt` as shown: `(effect index, layer)` in paint order,
/// with Responsive Design – Time, pins and the roll / crawl offset applied. Includes hidden
/// layers (their `enabled` is false).
pub fn item_layer_specs(item: &TrackItem, mt: Tick, canvas: (u32, u32)) -> Vec<(usize, LayerSpec)> {
    let (t, u, d) = graphic_time(item, mt);
    let (idx, mut specs) = indexed_specs(&item.effects, t, canvas);
    if let Some(meta) = item.graphic.as_deref() {
        apply_roll(meta, &mut specs, u, d, canvas);
    }
    idx.into_iter().zip(specs).collect()
}

fn indexed_specs(effects: &[EffectInstance], t: Tick, canvas: (u32, u32)) -> (Vec<usize>, Vec<LayerSpec>) {
    let mut idx = Vec::new();
    let mut specs = Vec::new();
    for (i, e) in effects.iter().enumerate() {
        if filmcraft_project::graphic::is_layer(e)
            && let Some(mut s) = eval_layer(e, t, canvas)
        {
            let path = nested_path(e, t);
            // Only backdrop-dependent previews inherit opacity per leaf.
            // A recovered motion group's masks and fades belong to its
            // composite, even when panel preview is enabled elsewhere.
            if passthrough(e, t, &s) {
                s.transform.opacity *= path.iter().map(|(_, a)| a).product::<f64>() as f32;
            } else if path.iter().any(|(_, alpha)| *alpha == 0.) {
                s.transform.opacity = 0.;
            }
            idx.push(i);
            specs.push(s);
        }
    }
    apply_pins(&mut specs, canvas);
    group::translate(effects, t, canvas, &mut specs);
    (idx, specs)
}

/// Move every layer by the roll / crawl offset at clip time `u` of a clip `d` long.
pub fn apply_roll(meta: &GraphicMeta, specs: &mut [LayerSpec], u: Tick, d: Tick, canvas: (u32, u32)) {
    if meta.roll.mode == filmcraft_project::RollMode::Off {
        return;
    }
    let Some(cb) = content_bounds(specs) else { return };
    let (dx, dy) = roll_offset(&meta.roll, u, d, canvas, cb);
    for s in specs.iter_mut() {
        s.transform.position = Vec2::new(s.transform.position.x + dx, s.transform.position.y + dy);
    }
}

/// Draw all layers of a graphic clip at media time `mt` onto `out`; `m` maps graphic canvas
/// pixels to `out` pixels.
pub fn render_graphic(item: &TrackItem, mt: Tick, canvas: (u32, u32), m: &Affine, out: &mut Image) {
    for r in tight_rasters(item, mt, canvas, m, out.w, out.h) {
        composite_raster(out, &r, 0, 0);
    }
}

/// Draw a graphic's layers (an effect list, without clip settings) at time `t` onto `out`.
pub fn render_graphic_layers(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), m: &Affine, out: &mut Image) {
    let (idx, specs) = indexed_specs(effects, t, canvas);
    let layers = idx.into_iter().zip(specs).collect::<Vec<_>>();
    for r in paint_rasters(effects, t, canvas, m, out.w, out.h, &layers) {
        composite_raster(out, &r, 0, 0);
    }
}

/// All layers composed into one tight image (for the GPU plan): `(image, x, y)` in output pixels.
pub fn render_graphic_tight(item: &TrackItem, mt: Tick, canvas: (u32, u32), m: &Affine, w: usize, h: usize) -> Option<(Image, i32, i32)> {
    compose_tight(&tight_rasters(item, mt, canvas, m, w, h), w, h)
}

mod frames;

pub(crate) fn plan_graphic(
    item: &TrackItem,
    mt: Tick,
    canvas: (u32, u32),
    m: &Affine,
    w: usize,
    h: usize,
) -> Option<(Arc<filmcraft_frame::VideoFrame>, i32, i32)> {
    let layers = tight_rasters(item, mt, canvas, m, w, h);
    let _frame = stage_d::span(-1, mt.0);
    frames::frame(&layers, w, h)
}

/// Within one document revision, compare the sampled parameters and
/// complete mask geometry before sharing a prepared title picture.
pub fn unchanged_package_frame(item: &TrackItem, from: Tick, to: Tick, canvas: (u32, u32)) -> bool {
    let a = graphic_time(item, item.effect_time_at(from)).0;
    let b = graphic_time(item, item.effect_time_at(to)).0;
    for e in &item.effects {
        if !filmcraft_project::graphic::is_layer(e) {
            if e.is_animated() || !matches!(e.effect.as_str(), "motion" | "opacity" | "time_remap") {
                return false;
            }
            continue;
        }
        if e.params.iter().any(|(key, p)| key != "fc_native_mask_time" && p.is_animated() && p.value_at(a) != p.value_at(b)) {
            return false;
        }
        if e.params.contains_key("fc_native_mask") {
            let Some(spec) = eval_layer(e, a, canvas) else {
                return false;
            };
            let Some(first) = native_mask::at(e, a, &spec) else {
                return false;
            };
            if native_mask::at(e, b, &spec).as_ref() != Some(&first) {
                return false;
            }
        }
    }
    true
}

fn tight_rasters(item: &TrackItem, mt: Tick, canvas: (u32, u32), m: &Affine, w: usize, h: usize) -> Vec<Arc<LayerRaster>> {
    let t = graphic_time(item, mt).0;
    let layout_time = stage_d::span(-2, t.0);
    let layers = item_layer_specs(item, mt, canvas);
    drop(layout_time);
    paint_rasters(&item.effects, t, canvas, m, w, h, &layers)
}

// The path distinguishes instances of a reused source. Read group keys at
// the same responsive media time as their children, including after reopen.
fn nested_path(effect: &EffectInstance, t: Tick) -> Vec<(u64, f64)> {
    let Some(filmcraft_project::ParamValue::Text(path)) = effect.params.get("fc_nested_path").map(|p| &p.value) else { return Vec::new() };
    if path.len() > 167 {
        return Vec::new();
    }
    let mut result = Vec::new();
    for (i, id) in path.split('/').enumerate() {
        if i >= 8 {
            return Vec::new();
        }
        let Ok(instance) = id.parse::<u64>() else { return Vec::new() };
        let Some(alpha) = effect.params.get(&format!("fc_nested_{i}")).and_then(|p| p.value_at(t).as_f64()).filter(|a| (0.0..=100.).contains(a)) else {
            return Vec::new();
        };
        result.push((instance, alpha / 100.));
    }
    result
}

fn passthrough(e: &EffectInstance, t: Tick, spec: &LayerSpec) -> bool {
    matches!(spec.content, LayerContent::Shape(_)) && panel::active(e, t) && !motion_group(e)
}

// All siblings of the same outer instance carry this marker. A descendant
// without its own expression must still composite with the moving members.
fn motion_group(e: &EffectInstance) -> bool {
    e.params.get("fc_motion_group").and_then(|p| p.value.as_bool()) == Some(true)
}

fn paint_rasters(
    effects: &[EffectInstance],
    t: Tick,
    canvas: (u32, u32),
    m: &Affine,
    w: usize,
    h: usize,
    layers: &[(usize, LayerSpec)],
) -> Vec<Arc<LayerRaster>> {
    let _mask_window = mask_reuse::Frame::begin();
    let paint = GroupPaint::read(effects, t, canvas, m, layers.iter().map(|(i, s)| (*i, s)));
    let layout = bands::layout(effects, layers);
    let mut passes = passes::Collector::new(effects, layout);
    let mut rasters: Vec<_> = layers
        .iter()
        .filter_map(|(i, spec)| {
            let _row = stage_d::span(*i as i64, t.0);
            let e = &effects[*i];
            let path = nested_path(e, t);
            if path.iter().any(|(_, a)| *a == 0.) {
                return None;
            }
            let mut space = spatial::Space::read(e, t, spec, path.len(), canvas, |depth| m.then_apply(&group::mask_view(effects, t, canvas, spec, e, depth)));
            let band = e.params.contains_key("fc_cutout_band");
            if band && layout.is_none() {
                return None;
            }
            let raster = layer_at(e, t, spec, m, (w, h), GroupPaint { band: if band { layout } else { None }, ..paint }, space.as_mut())?;
            stage_d::record(stage_d::Field::Visible, 1);
            let group = path.into_iter().enumerate().map(|(i, (id, alpha))| (id, alpha, space.as_mut().and_then(|s| s.clips[i].take()))).collect::<Vec<_>>();
            let item = if passthrough(e, t, spec) { (Vec::new(), nested::clip_leaf(raster, &group)?) } else { (group, raster) };
            passes.collect(e, spec, item, band)
        })
        .collect();
    let _nested = stage_d::span(-3, t.0);
    passes.apply(&mut rasters, w, h);
    let result = nested::compose(rasters, w, h);
    if let Some(layout) = layout
        && let Some(raster) = diagonal::project(effects, layers, t, layout, m, (w, h), &result)
    {
        return vec![raster];
    }
    result
}

#[derive(Clone, Copy)]
struct Overlay {
    mode: Blend,
    color: [f32; 4],
}
impl Overlay {
    fn read(effect: &EffectInstance, t: Tick) -> Option<Self> {
        let mut color = effect.params.get("fc_style_color")?.value_at(t).as_color()?;
        if let Some(opacity) = effect.params.get("fc_overlay_opacity") {
            color[3] = opacity.value_at(t).as_f64()? as f32;
        }
        let filmcraft_project::ParamValue::Text(mode) = &effect.params.get("fc_style_mode")?.value else { return None };
        let mode = match mode.as_str() {
            "normal" => Blend::Normal,
            "multiply" => Blend::Multiply,
            "screen" => Blend::Screen,
            "overlay" => Blend::Overlay,
            "color" => Blend::Color,
            _ => return None,
        };
        color.iter().all(|x| (0.0..=1.).contains(x)).then_some(Self { color, mode })
    }
    fn apply(self, img: &mut Image) {
        let table = Transfer::shared();
        let [r, g, b, amount] = self.color;
        if amount == 0. {
            return;
        }
        img.px.par_chunks_mut(4096).for_each(|row| {
            for px in row.as_chunks_mut::<4>().0 {
                let a = px[3];
                if a <= 0. {
                    continue;
                }
                let base = std::array::from_fn(|i| Transfer::sample(&table.encode, (px[i] / a).clamp(0., 1.)));
                let mixed = if self.mode == Blend::Normal { [r, g, b] } else { crate::blend::blend_rgb(self.mode, base, [r, g, b]) };
                for i in 0..3 {
                    let v = base[i] + amount * (mixed[i] - base[i]);
                    px[i] = a * Transfer::sample(&table.decode, v.clamp(0., 1.));
                }
            }
        });
    }
}

#[derive(Debug)]
struct TextRamp {
    mode: Blend,
    offset: [f32; 2],
    kind: f32,
    stops: Vec<(f32, [f32; 4])>,
    angle: f32,
    scale: f32,
    amount: f32,
}
impl TextRamp {
    fn read(effect: &EffectInstance, t: Tick) -> Option<Self> {
        let filmcraft_project::ParamValue::Text(data) = &effect.params.get("fc_gradient_style")?.value else {
            return None;
        };
        let amount = effect.params.get("fc_gradient_amount")?.value_at(t).as_f64()? as f32 / 100.;
        if data.len() > 16384 || !(0.0..=1.).contains(&amount) || amount == 0. {
            return None;
        }
        let (stops, [angle, scale, mode, x, y, kind]): (Vec<(f32, [f32; 4])>, [f32; 6]) = serde_json::from_str(data).ok()?;
        let mode = match mode {
            1. => Blend::Normal,
            5. => Blend::Multiply,
            11. => Blend::Screen,
            13. => Blend::LinearDodge,
            16. => Blend::Overlay,
            17. => Blend::SoftLight,
            18. => Blend::HardLight,
            29. => Blend::Color,
            _ => return None,
        };
        if !matches!(kind, 1. | 2. | 4.) || !(x.abs() <= 1000. && y.abs() <= 1000.) {
            return None;
        }
        if !(2..=64).contains(&stops.len())
            || stops.windows(2).any(|p| p[0].0 >= p[1].0)
            || !angle.is_finite()
            || !(1.0..=1000.).contains(&scale)
            || stops.iter().any(|(p, c)| !(0.0..=1.).contains(p) || c.iter().any(|x| !(0.0..=1.).contains(x)))
        {
            return None;
        }
        Some(Self { stops, angle, scale, amount, mode, offset: [x, y], kind })
    }
    fn apply(&self, r: &mut LayerRaster, m: &Xform, [l, t, right, b]: [f32; 4]) {
        let Some(inv) = invert_xform(m) else { return };
        let (dy, dx) = (-self.angle).to_radians().sin_cos();
        let span = ((right - l) * dx.abs() + (b - t) * dy.abs()) * self.scale / 100.;
        if span < 0.001 {
            return;
        }
        let table = Transfer::shared();
        r.img.px.par_chunks_mut(r.img.w * 4).enumerate().for_each(|(y, row)| {
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                if p[3] <= 0. {
                    continue;
                }
                let (u, v) = apply(&inv, r.x as f32 + x as f32 + 0.5, r.y as f32 + y as f32 + 0.5);
                let u = u - (l + right) * 0.5 - self.offset[0] * (right - l) / 100.;
                let v = v - (t + b) * 0.5 - self.offset[1] * (b - t) / 100.;
                let d = (u * dx + v * dy) / span;
                let z = match self.kind {
                    2. => u.hypot(v) * 2. / span,
                    4. => d.abs() * 2.,
                    _ => 0.5 + d,
                };
                let (a, b, k) = stop_interval(&self.stops, z);
                let f = |i: usize| a[i] + (b[i] - a[i]) * k;
                let amount = self.amount * f(3);
                let base = std::array::from_fn(|i| Transfer::sample(&table.encode, (p[i] / p[3]).clamp(0., 1.)));
                let rgb = [f(0), f(1), f(2)];
                let mixed = if self.mode == Blend::Normal { rgb } else { crate::blend::blend_rgb(self.mode, base, rgb) };
                for i in 0..3 {
                    p[i] = p[3] * Transfer::sample(&table.decode, (base[i] + (mixed[i] - base[i]) * amount).clamp(0., 1.));
                }
            }
        });
    }
}
#[cfg(test)]
#[path = "graphic_clip/character_tests.rs"]
mod character_tests;

// Keep each substituted glyph in the edited source character's cell.
// Measuring the substituted string as one run per character matches the
// way the output will be shaped after adding tracking overrides.
fn hold_character_cells(original: &TextProps, shifted: &mut TextProps, count: usize, center: bool) {
    if count > 128
        || original.vertical
        || original.align == 3
        || !original.runs.is_empty()
        || original.size < 0.1
        || (original.text == shifted.text && shifted.runs.is_empty())
    {
        return;
    }
    let before = text_layout(original);
    let [a] = before.lines.as_slice() else { return };
    if a.carets.len() != count + 1 || a.runs.iter().any(|(_, rtl)| *rtl) {
        return;
    }
    let mut tmp = shifted.clone();
    let mut prior = tmp.runs.into_iter().peekable();
    tmp.runs = tmp
        .text
        .char_indices()
        .map(|(i, c)| prior.next_if(|(range, _)| range.start == i).unwrap_or_else(|| (i..i + c.len_utf8(), Default::default())))
        .collect();
    let after = text_layout(&tmp);
    let [b] = after.lines.as_slice() else { return };
    if b.carets.len() != count + 1 || b.runs.iter().any(|(_, rtl)| *rtl) {
        return;
    }
    let residual = |i: usize| (a.carets[i + 1].1 - a.carets[i].1) - (b.carets[i + 1].1 - b.carets[i].1);
    // Kerning adjusts the distance to the next glyph. It should move
    // the next origin, not shrink the cell used to center a replacement.
    // Only use nominal advances for one-to-one shaping in the same face.
    let nominal = if center && original.kerning && count > 1 && before.glyphs.len() == count {
        let mut plain = original.clone();
        plain.kerning = false;
        let plain = text_layout(&plain);
        (plain.lines.len() == 1
            && plain.lines[0].carets.len() == count + 1
            && plain.glyphs.len() == count
            && plain.glyphs.iter().zip(&before.glyphs).all(|(p, k)| p.id == k.id && p.face == k.face && p.cluster == k.cluster))
        .then_some(plain)
    } else {
        None
    };
    let centers = nominal.as_ref().map_or(a, |l| &l.lines[0]);
    // Fading a single glyph breaks the shaping run. Preserve kerning for
    // unchanged glyphs and center only actual substitute characters.
    let offset: Vec<_> = original
        .text
        .chars()
        .zip(shifted.text.chars())
        .enumerate()
        .map(|(i, (src, dst))| {
            if center && src != dst {
                let width = centers.carets[i + 1].1 - centers.carets[i].1;
                (width - (b.carets[i + 1].1 - b.carets[i].1)) * 0.5
            } else {
                0.
            }
        })
        .collect();
    if offset.len() != count || count == 0 {
        return;
    }
    for (i, (_, style)) in tmp.runs.iter_mut().enumerate() {
        let delta = residual(i);
        if !delta.is_finite() || delta.abs() > original.size * 3. {
            return;
        }
        // Closing the loop preserves total line advance.
        let spacing = delta + offset[(i + 1) % count] - offset[i];
        if !spacing.is_finite() || spacing.abs() > original.size * 3. {
            return;
        }
        style.tracking = Some(original.tracking + spacing * 1000. / original.size);
    }
    // A paragraph must still fit on one line after spacing adjustments.
    if original.box_width > 0. && text_layout(&tmp).lines.len() != 1 {
        return;
    }
    shifted.runs = tmp.runs;
}

// Shift the evaluated glyphs, leaving the source text and layout bindings editable.
fn character_frame(effect: &EffectInstance, t: Tick, spec: &LayerSpec) -> Option<LayerSpec> {
    if !effect.params.contains_key("fc_char_0_0") {
        return None;
    }
    let LayerContent::Text(text) = &spec.content else { return None };
    if text.text.len() > 16384 {
        return None;
    }
    let mut chars: Vec<_> = text.text.chars().collect();
    let n = chars.len();
    let mut substitutions = false;
    let mut alpha = vec![1.; n];
    if n == 0 {
        return None;
    }
    for i in 0..4 {
        let field = |j: usize| effect.params.get(&format!("fc_char_{i}_{j}"))?.value_at(t).as_f64().filter(|v| v.abs() <= 65535.);
        let Some(offset) = field(0) else { break };
        let opacity = field(6).unwrap_or(100.) / 100.;
        let unrestricted = field(7) == Some(2.);
        let smooth = field(8).unwrap_or(100.).clamp(0., 100.) / 100.;
        let (start, end, shift, amount) = (field(1)?, field(2)?, field(3)?, field(4)?);
        let a = (start.min(end) + shift) * n as f64 / 100.;
        let b = (start.max(end) + shift) * n as f64 / 100.;
        let mut order: Vec<_> = (0..n).collect();
        if let Some(seed) = field(5) {
            let mut state = seed as i64 as u64;
            for k in (1..n).rev() {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                order.swap(k, (state >> 32) as usize % (k + 1));
            }
        }
        for (index, ch) in chars.iter_mut().enumerate() {
            let slot = order[index] as f64;
            let coverage = ((slot + 1.).min(b) - slot.max(a)).clamp(0., 1.);
            // A hard selector switches at a character's midpoint. At full
            // smoothness partially selected glyphs carry fractional opacity.
            let weight = if smooth == 0. { coverage.round() } else { ((coverage - 0.5) / smooth + 0.5).clamp(0., 1.) };
            alpha[index] *= (1. + (opacity - 1.) * weight * amount / 100.).clamp(0., 1.) as f32;
            let delta = (weight * amount * offset / 100.).round() as i64;
            if unrestricted && delta != 0 && !ch.is_control() && !ch.is_whitespace() {
                substitutions = true;
                // Animate the display string only. Suppress nonprinting
                // substitutions so generated controls cannot break lines
                // or change the direction of the surrounding text.
                *ch = u32::try_from(*ch as i64 + delta)
                    .ok()
                    .and_then(char::from_u32)
                    .filter(|c| !c.is_control() && !matches!(*c,'\u{061c}'|'\u{200b}'..='\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2060}'..='\u{206f}'|'\u{feff}'))
                    .unwrap_or(' ');
            } else if ch.is_ascii_alphanumeric() {
                let (lo, count) = if ch.is_ascii_digit() {
                    (48, 10)
                } else if ch.is_ascii_uppercase() {
                    (65, 26)
                } else {
                    (97, 26)
                };
                *ch = (lo + (*ch as i64 - lo + delta).rem_euclid(count)) as u8 as char;
            }
        }
    }
    // During scrambling, a missing glyph in the selected face leaves
    // its cell empty. Keep normal fallback for user text, missing fonts
    // and styled runs whose effective face can differ from the layer.
    if substitutions && n <= 128 && text.runs.is_empty() && !text.font.is_empty() && text.caps == 0 {
        use filmcraft_text::fonts;
        fonts::PrivateFonts::layout(|| {
            let resolved = fonts::resolve(&text.font, &text.style);
            if !resolved.missing {
                let face = fonts::face(resolved.face);
                for (ch, src) in chars.iter_mut().zip(text.text.chars()) {
                    if *ch != src && !ch.is_whitespace() && face.has_char(src) && !face.has_char(*ch) {
                        *ch = ' ';
                    }
                }
            }
        });
    }
    let mut out = spec.clone();
    let LayerContent::Text(s) = &mut out.content else { return None };
    s.text = chars.into_iter().collect();
    // Character styles use UTF-8 byte ranges. A shifted glyph may now
    // occupy a different number of bytes than the editable original.
    if !s.runs.is_empty() && s.text != text.text {
        let mut offsets = vec![0; text.text.len() + 1];
        for ((src, _), (dst, _)) in text.text.char_indices().zip(s.text.char_indices()) {
            offsets[src] = dst;
        }
        offsets[text.text.len()] = s.text.len();
        for (range, _) in &mut s.runs {
            *range = *offsets.get(range.start)?..*offsets.get(range.end)?;
        }
    }
    if alpha.iter().all(|&v| v == alpha[0]) {
        out.transform.opacity *= alpha[0];
    } else if n <= 512 && s.runs.len() <= 512 {
        // Resolve style indices before splitting runs. Both the fill and the
        // independently resolved outline must disappear in a selector gap.
        let mut runs = Vec::with_capacity(n);
        let mut sources = Vec::with_capacity(n);
        for ((at, ch), &v) in s.text.char_indices().zip(&alpha) {
            let prior = s.runs.iter().position(|(r, _)| r.contains(&at));
            if prior.is_none() && v == 1. && out.appearance.strokes.is_empty() {
                continue;
            }
            let mut style = prior.map(|i| s.runs[i].1.clone()).unwrap_or_default();
            if v != 1.
                && let Some(mut color) = style.fill.or(out.appearance.fill)
            {
                color[3] *= v;
                style.fill = Some(color);
            }
            runs.push((at..at + ch.len_utf8(), style));
            sources.push(prior);
        }
        for stroke in &mut out.appearance.strokes {
            stroke.runs = sources
                .iter()
                .zip(&alpha)
                .map(|(&prior, &v)| {
                    let mut style = prior.and_then(|i| stroke.runs.get(i)).copied().unwrap_or(stroke.style);
                    style.color[3] *= v;
                    style
                })
                .collect();
        }
        s.runs = runs;
    }
    if (text.text != s.text || effect.params.contains_key("fc_fitted_row"))
        && !matches!(effect.params.get("fc_hold_cells").map(|v| v.value_at(t)), Some(filmcraft_project::ParamValue::Bool(false)))
    {
        let center = substitutions && effect.params.contains_key("fc_fitted_row") && spec.transform.rotation == 0.;
        hold_character_cells(text, s, n, center);
    }
    // Width-linked rows were fitted around their ink center. Reapply this
    // constraint after scrambling: blank substitutions still reserve their
    // advance, but must not drag the visible title toward one side.
    if substitutions
        && n <= 128
        && !text.vertical
        && s.text != text.text
        && effect.params.contains_key("fc_fitted_row")
        && spec.transform.rotation == 0.
        && let Some([left, top, right, bottom]) = text_ink_bounds(spec)
        && let Some([x, y, r, b]) = text_ink_bounds(&out)
    {
        let delta = Vec2::new((left + right - x - r) * 0.5, (top + bottom - y - b) * 0.5);
        if delta.x.abs() <= (right - left) * 0.5 && delta.y.abs() <= (bottom - top) * 0.5 {
            out.transform.position = out.transform.position + delta;
        }
    }
    Some(out)
}
#[derive(Clone, Copy)]
struct GroupPaint {
    rail_open: u8,
    band: Option<bands::Layout>,
    single_pass: bool,
    sweep: Option<Sweep>,
    displaced: bool,
}

impl GroupPaint {
    fn read<'a>(effects: &[EffectInstance], t: Tick, canvas: (u32, u32), m: &Affine, mut layers: impl Iterator<Item = (usize, &'a LayerSpec)>) -> Self {
        let spread = effects.iter().find_map(|e| e.params.get("fc_glitch_spread")).and_then(|p| p.value_at(t).as_f64());
        // Color-separated text already builds up coverage across
        // several passes. Only add weight to an isolated outline.
        let single_pass = spread.is_some() && !layers.any(|(i, s)| s.enabled && s.transform.opacity > 0. && effects[i].params.contains_key("fc_pass_shift"));
        Self {
            rail_open: panel::rail_open(effects, t),
            band: None,
            single_pass,
            sweep: Sweep::read(effects, t, canvas, m),
            displaced: spread.is_some_and(|v| v.is_finite() && v > 0.),
        }
    }
}

fn layer_at(
    effect: &EffectInstance,
    t: Tick,
    spec: &LayerSpec,
    m: &Affine,
    (w, h): (usize, usize),
    GroupPaint { rail_open, band, sweep, displaced, single_pass }: GroupPaint,
    space: Option<&mut spatial::Space>,
) -> Option<Arc<LayerRaster>> {
    // Visibility and opacity are already evaluated by the group layout.
    // Skip mask decoding, shaping and cache work for hidden passes.
    if !spec.enabled || spec.transform.opacity <= 0. {
        return None;
    }
    let panel = panel::Panel::read(effect, t);
    // The estimated wipe replaces the projected text matte during the
    // opening. Intersecting both would hide the incoming glyphs twice.
    let mut masks = if matches!(panel, Some(panel::Panel::Reveal(1..=750)))
        && matches!(spec.content, LayerContent::Text(_))
        && effect.params.contains_key("fc_native_mask")
        && (passes::legacy() || effect.params.contains_key("fc_fit_text_matte"))
    {
        Vec::new()
    } else {
        native_mask::at_skipping(effect, t, spec, space.as_ref().map_or(&[], |s| s.skip.as_slice()))?
    };
    if let Some(bands::Layout { size: (width, height), refit, side, .. }) = band
        && !native_mask::fit_band(
            &mut masks,
            width / spec.transform.scale.x.abs() as f32,
            height / spec.transform.scale.y.abs() as f32,
            (refit && !passes::legacy()).then_some(side / spec.transform.scale.x.abs() as f32),
        )
    {
        return None;
    }
    let rail = || panel::Panel::rail(effect, t, spec, &masks, w, h, rail_open);
    let panel = match panel {
        Some(panel::Panel::Shade(..)) => rail()
            .filter(|v| matches!(v, panel::Panel::ReverseRail(..)) || (rail_open > 0 && matches!(v, panel::Panel::Rail(..) | panel::Panel::BackRail(..))))
            .or(panel),
        _ => panel.or_else(rail),
    };
    if masks.is_empty() && effect.params.contains_key("fc_native_mask") {
        stage_d::record(stage_d::Field::ReplacedMask, 1);
    }
    let animated = character_frame(effect, t, spec);
    stage_d::record(stage_d::Field::Character, animated.is_some() as u64);
    let spec = animated.as_ref().unwrap_or(spec);
    let blend = match effect.params.get("fc_vector_blend").map(|p| &p.value) {
        Some(filmcraft_project::ParamValue::Text(id)) => match id.as_str() {
            "add" => Blend::LinearDodge,
            "screen" => Blend::Screen,
            "multiply" => Blend::Multiply,
            "overlay" => Blend::Overlay,
            "difference" => Blend::Difference,
            _ => Blend::Normal,
        },
        _ => Blend::Normal,
    };
    let encoded = matches!(effect.params.get("fc_encoded_over").map(|p| &p.value), Some(filmcraft_project::ParamValue::Bool(true)));
    let subpixel = ["fc_fitted_width", "fc_char_0_0", "fc_hold_cells"].iter().all(|key| effect.params.contains_key(*key))
        && spec.appearance.strokes.is_empty()
        && spec.appearance.gradient.is_none()
        && matches!(&spec.content, LayerContent::Text(s) if s.runs.len() <= 128);
    let glyph_mode = if !subpixel {
        GlyphMode::Normal
    } else if displaced
        && matches!(effect.params.get("fc_pass_shift").map(|p| &p.value), Some(filmcraft_project::ParamValue::Vec2(v)) if v.x.abs() > 0. && v.x.hypot(v.y) <= 0.025)
    {
        GlyphMode::Displaced
    } else if single_pass {
        GlyphMode::SinglePass
    } else {
        GlyphMode::Fitted
    };
    let matrix = xform(&m.then_apply(&space.as_ref().map_or_else(|| layer_matrix(spec), |s| s.transform(spec))));
    let glow = Glow::read(effect, t);
    let radial = Radial::read(effect, t, &matrix);
    let light = (glow.is_some() || radial.is_some()).then_some(Lighting { glow, radial });
    let clip = if masks.is_empty() && panel.is_none() && light.is_none() { space.and_then(|s| s.grid_clip(effect, t, spec)) } else { None };
    let mask_input = match &clip {
        Some(c) => (c.masks.as_slice(), &c.matrix),
        None => (masks.as_slice(), &matrix),
    };
    cached(
        spec,
        &matrix,
        w,
        h,
        mask_input,
        light,
        (
            blend,
            encoded,
            Overlay::read(effect, t),
            TextRamp::read(effect, t),
            panel,
            glyph_mode,
            sweep.filter(|_| effect.params.contains_key("fc_panel_preview") && matches!(spec.content, LayerContent::Shape(_))),
        ),
    )
}

fn tight_bounds(rasters: &[Arc<LayerRaster>], w: usize, h: usize) -> Option<[i32; 4]> {
    let x0 = rasters.iter().map(|r| r.x).min()?.max(0);
    let y0 = rasters.iter().map(|r| r.y).min()?.max(0);
    let x1 = rasters.iter().map(|r| r.x + r.img.w as i32).max()?.min(w as i32);
    let y1 = rasters.iter().map(|r| r.y + r.img.h as i32).max()?.min(h as i32);
    (x1 > x0 && y1 > y0).then_some([x0, y0, x1, y1])
}

fn compose_tight(rasters: &[Arc<LayerRaster>], w: usize, h: usize) -> Option<(Image, i32, i32)> {
    let [x0, y0, x1, y1] = tight_bounds(rasters, w, h)?;
    let mut img = Image::new((x1 - x0) as usize, (y1 - y0) as usize);
    compose_rows(&mut img, rasters, -x0, -y0, [0, 0, x1 - x0, y1 - y0]);
    Some((img, x0, y0))
}

#[cfg(test)]
mod tests;

fn clipped_shape_window(bb: [f32; 4], masks: &[native_mask::Sample], m: &Xform) -> [f32; 4] {
    if (bb[2] - bb[0]) * (bb[3] - bb[1]) > 65536.
        && let Some([l, t, r, b]) = native_mask::clip_bounds(masks, m, bb)
    {
        return [bb[0].max(l - 2.), bb[1].max(t - 2.), bb[2].min(r + 2.), bb[3].min(b + 2.)];
    }
    bb
}
