//! Closed cubic alpha masks in layer pixels. A vertex stores the anchor and
//! incoming and outgoing handle offsets. Keys are in remapped graphic ticks.
use super::{EffectInstance, Hash, Hasher, Mask, Tick, Xform, apply, fill_into};
use filmcraft_project::ParamValue;
use filmcraft_text::Path;
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize, Hash, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Add,
    Subtract,
    // Subtract a child only where its immediately following matte lets it through.
    SubtractPair,
    PairAdd,
    PairMatte,
    Intersect,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Track {
    mode: Mode,
    #[serde(default)]
    inverted: bool,
    keys: Vec<Key>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    tick: i64,
    vertices: Vec<[f32; 6]>,
    #[serde(default = "opaque")]
    opacity: f32,
    #[serde(default)]
    feather: f32,
    #[serde(default)]
    expansion: f32,
}

fn opaque() -> f32 {
    1.
}

#[derive(Clone, PartialEq)]
pub(super) struct Sample {
    pub(super) outline: bool,
    mode: Mode,
    inverted: bool,
    pub(super) opacity: f32,
    feather: f32,
    expansion: f32,
    vertices: Vec<[f32; 6]>,
}

impl Hash for Sample {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.outline.hash(h);
        self.mode.hash(h);
        self.inverted.hash(h);
        self.opacity.to_bits().hash(h);
        self.feather.to_bits().hash(h);
        self.expansion.to_bits().hash(h);
        self.vertices.len().hash(h);
        for v in self.vertices.iter().flatten() {
            v.to_bits().hash(h);
        }
    }
}

impl Track {
    // A decoded track is immutable. Check every vertex once when admitting
    // it to the cache instead of rescanning every key for every frame.
    fn validate(&self) -> Option<()> {
        let n = self.keys.first()?.vertices.len();
        if !(2..=512).contains(&n)
            || self.keys.len() > 512
            || self.keys.windows(2).any(|w| w[0].tick >= w[1].tick)
            || self.keys.iter().any(|k| {
                k.vertices.len() != n
                    || !(0.0..=1.0).contains(&k.opacity)
                    || !(0.0..=4096.).contains(&k.feather)
                    || !(-4096.0..=4096.).contains(&k.expansion)
                    || !k.vertices.iter().flatten().all(|x| x.abs() <= 1_000_000.)
            })
        {
            return None;
        }
        Some(())
    }
    fn sample(&self, tick: i64) -> Option<Sample> {
        let i = self.keys.partition_point(|k| k.tick <= tick);
        let a = self.keys.get(i.saturating_sub(1))?;
        let b = self.keys.get(i).unwrap_or(a);
        let u = if a.tick == b.tick { 0. } else { (tick.abs_diff(a.tick) as f64 / b.tick.abs_diff(a.tick) as f64) as f32 };
        let lerp = |x: f32, y: f32| x + (y - x) * u;
        let vertices = a.vertices.iter().zip(&b.vertices).map(|(p, q)| std::array::from_fn(|j| lerp(p[j], q[j]))).collect();
        Some(Sample {
            outline: false,
            mode: self.mode,
            inverted: self.inverted,
            opacity: lerp(a.opacity, b.opacity),
            feather: lerp(a.feather, b.feather),
            expansion: lerp(a.expansion, b.expansion),
            vertices,
        })
    }
}

// A text-dependent matte whose expression is unavailable can have a stale
// rectangle after a text edit. Compute one expansion from the middle key
// and apply it throughout the track, so a reveal can still start closed.
// Only the importer marks approximated single rectangles for this path.
fn fit_text(track: &Track, sample: &mut Sample, bounds: [f32; 4]) {
    let reference = &track.keys[track.keys.len() / 2].vertices;
    if !matches!(track.mode, Mode::Intersect) || track.inverted || reference.len() != 4 || reference.iter().any(|v| v[2..].iter().any(|x| *x != 0.)) {
        return;
    }
    // Do not bring a concealed copy back into view. The text and the
    // reference rectangle must already overlap substantially on both axes.
    let mut ranges = [(0., 0.); 2];
    for (axis, range) in ranges.iter_mut().enumerate() {
        let min = reference.iter().map(|v| v[axis]).fold(f32::INFINITY, f32::min);
        let max = reference.iter().map(|v| v[axis]).fold(f32::NEG_INFINITY, f32::max);
        let size = bounds[axis + 2] - bounds[axis];
        let overlap = max.min(bounds[axis + 2]) - min.max(bounds[axis]);
        if size <= 0. || !size.is_finite() || max - min < 1. || overlap < size.min(max - min) * 0.5 {
            return;
        }
        *range = (min, max);
    }
    for (axis, (min, max)) in ranges.into_iter().enumerate() {
        let size = bounds[axis + 2] - bounds[axis];
        let margin = (size * 0.06).clamp(1., 32.);
        let start = min.min(bounds[axis] - margin);
        let end = max.max(bounds[axis + 2] + margin);
        let scale = (end - start) / (max - min);
        if !(1.0..=16.0).contains(&scale) {
            continue;
        }
        for v in &mut sample.vertices {
            v[axis] = (v[axis] - min) * scale + start;
            v[axis + 2] *= scale;
            v[axis + 4] *= scale;
        }
    }
}

// A clip's mask JSON stays fixed while scrubbing. Share the parsed tracks
// across comparisons and raster workers. Verify the full string on lookup.
fn tracks(json: &str) -> Option<std::sync::Arc<Vec<Track>>> {
    use std::sync::{Arc, Mutex, OnceLock};
    type Store = std::collections::VecDeque<(String, Arc<Vec<Track>>)>;
    static CACHE: OnceLock<Mutex<Store>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some((_, v)) = cache.lock().ok()?.iter().find(|(s, _)| s == json) {
        return Some(v.clone());
    }
    let data: Vec<Track> = serde_json::from_str(json).ok()?;
    if !(1..=16).contains(&data.len()) {
        return None;
    }
    for track in &data {
        track.validate()?;
    }
    let data = Arc::new(data);
    let mut c = cache.lock().ok()?;
    // Multiple frame workers can finish decoding the same cold track.
    // Admit only one copy so these races cannot evict other active masks.
    if let Some((_, existing)) = c.iter().find(|(s, _)| s == json) {
        return Some(existing.clone());
    }
    let mib = if option_env!("FILMCRAFT_STACK_CACHE_MIB").and_then(|s| s.parse::<usize>().ok()).is_some_and(|n| n >= 4096) { 16 } else { 4 };
    while c.len() >= 16 * mib || c.iter().map(|(s, _)| s.len()).sum::<usize>() + json.len() > mib << 20 {
        c.pop_front()?;
    }
    c.push_back((json.to_owned(), data.clone()));
    Some(data)
}

#[derive(Clone, Copy)]
pub(super) enum PlateMotion {
    // Remaining fraction of a full crossing between opposite corners.
    Crossing(f64),
    // Displacement of a single plate relative to its parked endpoint.
    Inset(f64),
}

// A pair of opposed wipes can carry the same motion in two scales. When
// the projected edge is unavailable the reader can retain a full-width
// rectangle instead. Read the closing plate before the handoff and the
// opening plate afterwards. Require evidence that their widths really
// are complementary at the handoff. This also works in reverse on exit.
fn crossing(plates: &[Track], t: Tick) -> Option<f64> {
    let [a, b] = plates else { return None };
    for plate in plates {
        if plate.mode != Mode::Subtract || plate.inverted || plate.keys.first()?.vertices.len() != 4 {
            return None;
        }
    }
    let width = |v: &[[f32; 6]]| {
        let (l, r) = v.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(l, r), p| (l.min(p[0]), r.max(p[0])));
        r - l
    };
    let at = |plate: &Track, tick| plate.sample(tick).map(|s| width(&s.vertices));
    let start = a.keys.first()?.tick.max(b.keys.first()?.tick);
    let end = a.keys.last()?.tick.min(b.keys.last()?.tick);
    let middle = start.midpoint(end);
    let (x, y) = (at(a, middle)?, at(b, middle)?);
    let (opening, closing, full, base) = if x > y { (a, b, x, y) } else { (b, a, y, x) };
    if start >= end || base < 1. || full <= 2. * base || [a, b].iter().any(|p| at(p, start).is_none_or(|w| (w / base - 1.).abs() > 0.001)) {
        return None;
    }
    let handoff = opening.keys.iter().find(|k| k.tick >= start && k.tick <= middle && width(&k.vertices) >= full * 0.5)?;
    let sum = width(&handoff.vertices) / full + at(closing, handoff.tick)? / base;
    if (sum - 1.).abs() > 0.001 {
        return None;
    }
    let fraction = at(opening, t.0)? / full;
    let remaining = if fraction >= 0.5 { 1. - fraction } else { at(closing, t.0)? / base };
    (0.0..=1.).contains(&remaining).then_some(f64::from(remaining))
}

pub(super) fn plate_offset(layer: &EffectInstance, t: Tick) -> Option<PlateMotion> {
    if !layer.params.contains_key("fc_cutout_band") || layer.params.get("fc_rebased_strips")?.value_at(t) != ParamValue::Bool(true) {
        return None;
    }
    let ParamValue::Text(json) = &layer.params.get("fc_native_mask")?.value else { return None };
    let ParamValue::Choice(n @ 1..=15) = layer.params.get("fc_inner_subtractors")?.value else { return None };
    if json.len() > 1 << 20 {
        return None;
    }
    let data = tracks(json)?;
    let plates = data.get(1..=n as usize)?;

    if let Some(travel) = crossing(plates, t) {
        return Some(PlateMotion::Crossing(travel));
    }
    // Unpaired plates keep their previous bounded inset.
    let track = plates.iter().max_by_key(|v| v.keys.len())?;
    let center = |vertices: &[[f32; 6]]| {
        let (l, r) = vertices.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(l, r), v| (l.min(v[0]), r.max(v[0])));
        (l + r) * 0.5
    };
    let x = |k: &Key| center(&k.vertices);
    let lo = track.keys.iter().map(x).reduce(f32::min)?;
    let hi = track.keys.iter().map(x).reduce(f32::max)?;
    if hi - lo < 1. {
        return None;
    }
    let middle = track.keys.first()?.tick.midpoint(track.keys.last()?.tick);
    let rest = center(&track.sample(middle)?.vertices);
    let now = center(&track.sample(t.0)?.vertices);
    Some(PlateMotion::Inset(f64::from(((now - rest) / (hi - lo)).abs().min(0.5))))
}

#[test]
fn complementary_wipes_ignore_the_stored_rectangle_and_reverse_on_exit() {
    let track = |widths: [f32; 7], sign: f32| Track {
        mode: Mode::Subtract,
        inverted: false,
        keys: widths
            .into_iter()
            .enumerate()
            .map(|(i, w)| Key {
                tick: i as i64 * 20,
                vertices: [[0., 0.], [sign * w, 0.], [sign * w, 8.], [0., 8.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]).to_vec(),
                opacity: 1.,
                feather: 0.,
                expansion: 0.,
            })
            .collect(),
    };
    let mut pair = [track([16., 12., 8., 16., 8., 12., 16.], -1.), track([16., 16., 32., 64., 32., 16., 16.], 1.)];
    let start = crossing(&pair, Tick(0)).unwrap();
    let early = crossing(&pair, Tick(20)).unwrap();
    let late = crossing(&pair, Tick(50)).unwrap();
    assert!(start > early && early > 0.5 && late < 0.5 && late > crossing(&pair, Tick(60)).unwrap());
    pair.reverse();
    assert_eq!(crossing(&pair, Tick(100)), Some(early));
    assert_eq!(crossing(&pair, Tick(70)), Some(late));
    pair[1].keys[2].vertices = pair[1].keys[0].vertices.clone();
    assert!(crossing(&pair, Tick(20)).is_none());
}

pub(super) fn at(layer: &EffectInstance, t: Tick, spec: &super::LayerSpec) -> Option<Vec<Sample>> {
    at_skipping(layer, t, spec, &[])
}

/// Group paths use composition pixels. Neither text fitting nor the
/// shape-outline convention applies to their first path.
pub(super) fn group(json: &str, t: Tick) -> Option<Vec<Sample>> {
    if json.len() > 1 << 20 {
        return None;
    }
    tracks(json)?.iter().map(|track| track.sample(t.0)).collect()
}

pub(super) fn at_skipping(layer: &EffectInstance, t: Tick, spec: &super::LayerSpec, skip: &[usize]) -> Option<Vec<Sample>> {
    let Some(p) = layer.params.get("fc_native_mask") else { return skip.is_empty().then(Vec::new) };
    let ParamValue::Text(json) = &p.value else { return None };
    if json.len() > 1 << 20 {
        return None;
    }
    let tracks = tracks(json)?;
    if skip.len() > tracks.len() || skip.iter().enumerate().any(|(i, &k)| k >= tracks.len() || skip[..i].contains(&k)) {
        return None;
    }
    let mut samples: Vec<_> = tracks.iter().enumerate().filter(|(i, _)| !skip.contains(i)).map(|(_, track)| track.sample(t.0)).collect::<Option<_>>()?;
    if tracks.len() == 1 && !samples.is_empty() && matches!(layer.params.get("fc_fit_text_matte").map(|p| &p.value), Some(ParamValue::Bool(true))) {
        fit_text(&tracks[0], &mut samples[0], super::layer_local_bounds(spec));
    }
    if matches!(layer.params.get("fc_vector_outline").map(|p| &p.value), Some(ParamValue::Bool(true))) {
        if skip.contains(&0) {
            return None;
        }
        let first = samples.first_mut()?;
        if !matches!(first.mode, Mode::Add) || first.inverted || first.feather != 0. || first.expansion != 0. {
            return None;
        }
        first.outline = true;
        if skip.is_empty()
            && let Some(ParamValue::Choice(n @ 1..=15)) = layer.params.get("fc_inner_subtractors").map(|p| &p.value)
            && matches!(layer.params.get("fc_rebased_strips").map(|p| p.value_at(t)), Some(ParamValue::Bool(true)))
        {
            recover_cutouts(&mut samples, *n as usize);
        }
    }
    Some(samples)
}

// Reconstruct the short displacement around the two opposed cutouts.
// Require two matching side pulses with a reversed order on the way out.
// The middle stroke is independent and must never trigger the slide.
pub(super) fn slide(layer: &EffectInstance, t: Tick) -> Option<(f64, f64)> {
    if !layer.params.contains_key("fc_cutout_band") || layer.params.get("fc_rebased_strips")?.value_at(t) != ParamValue::Bool(true) {
        return None;
    }
    let ParamValue::Text(json) = &layer.params.get("fc_native_mask")?.value else { return None };
    let ParamValue::Choice(n @ 1..=15) = layer.params.get("fc_inner_subtractors")?.value else { return None };
    if json.len() > 1 << 20 {
        return None;
    }
    let all = tracks(json)?;
    let [base, rest @ ..] = all.as_slice() else { return None };
    let outer = rest.get(n as usize..)?;
    if outer.len() != 3 || base.keys.len() != 1 {
        return None;
    }
    let (l, top, r, b) = base.sample(t.0)?.path(&[1., 0., 0., 1., 0., 0.]).bounds()?;
    if r - l <= 1. || b - top <= 0. {
        return None;
    }
    let cy = (top + b) * 0.5;
    let mut pulses = [Vec::new(), Vec::new()];
    for strip in outer {
        if strip.mode != Mode::Subtract || strip.inverted || strip.keys.len() > 32 {
            return None;
        }
        for k in &strip.keys {
            if k.opacity <= 0. || k.vertices.len() != 4 {
                continue;
            }
            let mut xs = k
                .vertices
                .iter()
                .zip(k.vertices.iter().cycle().skip(1))
                .filter(|(a, z)| (a[1] > cy) != (z[1] > cy))
                .map(|(a, z)| a[0] + (z[0] - a[0]) * (cy - a[1]) / (z[1] - a[1]));
            let (Some(a), Some(z)) = (xs.next(), xs.next()) else {
                continue;
            };
            let pos = ((a + z) - (l + r)) * 0.5 / (r - l);
            if !(0.1..0.4).contains(&pos.abs()) || (a - z).abs() > (r - l) * 0.25 || xs.next().is_some() {
                continue;
            }
            pulses[usize::from(pos < 0.)].push((k.tick, f64::from(pos.abs())));
        }
    }
    let [(a, x), (d, z)] = pulses[0].as_slice() else { return None };
    let [(b, y), (c, w)] = pulses[1].as_slice() else { return None };
    if [y, w, z].iter().any(|&&v| (v - x).abs() > 0.01) {
        return None;
    }
    let phase = slide_phase(t.0, [*a, *b, *c, *d])?;
    Some((phase, (x + y + w + z) * 0.25))
}

fn slide_phase(t: i64, [a, b, c, d]: [i64; 4]) -> Option<f64> {
    if !(a < b && b < c && c < d) {
        return None;
    }
    // Ingress starts one pulse interval before the leading cut and
    // finishes at the handoff. On egress the motion follows the cut.
    let u = if t <= b { (a as f64 - t as f64) / (b as f64 - a as f64) } else { (t as f64 - d as f64) / (d as f64 - c as f64) - 1. };
    let phase = (u + 0.5) / 1.5;
    (phase > 0. && phase <= 1. + 1e-6).then_some(phase.min(1.))
}

#[test]
fn slide_clock_follows_both_mask_pulses_and_unequal_retiming() {
    let pulse = [120, 140, 400, 440];
    assert_eq!(slide_phase(99, pulse), None);
    assert_eq!(slide_phase(100, pulse), Some(1.));
    assert_eq!(slide_phase(120, pulse), Some(1. / 3.));
    assert_eq!(slide_phase(130, pulse), None);
    assert_eq!(slide_phase(440, pulse), None);
    assert_eq!(slide_phase(480, pulse), Some(1. / 3.));
    assert_eq!(slide_phase(520, pulse), Some(1.));
    assert_eq!(slide_phase(521, pulse), None);
    assert_eq!(slide_phase(120, [120, 120, 400, 440]), None);
}

// Cropping a diagonal at the new row bounds leaves horizontal ends.
// Slide each end of a straight rectangular strip along the long axis.
// Preserve the outer intercept, angle and any existing short ends.
fn shorten_strip(v: &mut [[f32; 6]], cy: f32, height: f32, intercept: f32, side: f32) {
    if v.len() != 4 || v.iter().any(|p| p[2..].iter().any(|x| x.abs() > 0.001)) {
        return;
    }
    let edge = |i: usize| (v[(i + 1) % 4][0] - v[i][0], v[(i + 1) % 4][1] - v[i][1]);
    let k = usize::from(edge(1).1.abs() > edge(0).1.abs());
    let (x, y) = edge(k);
    let (u, w) = edge(k + 1);
    let (a, b) = edge(k + 2);
    if y.abs() < height || w.abs() * 2. >= height || (x + a).abs() + (y + b).abs() > 0.05 || (x * u + y * w).abs() > 0.01 * x.hypot(y) * u.hypot(w) {
        return;
    }
    // An edited diagonal can retain a narrower cap than the fitted
    // square. Preserve the outer edge on a side cut. A centered cut
    // has no preferred side, so expand equally along the cap vector.
    // Reject unrelated scales and axial strokes.
    let scale = side / u.abs();
    let grow = if (1.0..=1.5).contains(&scale) && w.abs() > 0.5 * u.abs() && w.abs() < 2. * u.abs() { scale - 1. } else { 0. };
    if grow > 0. {
        let share = if intercept.abs() <= side {
            0.5
        } else if u * intercept < 0. {
            1.
        } else {
            0.
        };
        for (first, portion) in [(k, share - 1.), (k + 2, share)] {
            for index in [first, (first + 1) % 4] {
                v[index][0] += portion * u * grow;
                v[index][1] += portion * w * grow;
            }
        }
    }
    let half = (height - w.abs() * grow) * 0.5;
    let (top, bottom) = (cy - half, cy + half);
    for i in [(k + 1) % 4, (k + 3) % 4] {
        let j = (i + 1) % 4;
        let low = v[i][1].min(v[j][1]);
        let high = v[i][1].max(v[j][1]);
        let dy = if high < cy {
            (top - low).max(0.)
        } else if low > cy {
            (bottom - high).min(0.)
        } else {
            0.
        };
        for index in [i, j] {
            v[index][0] += dy * x / y;
            v[index][1] += dy;
        }
    }
}
#[test]
fn refit_preserves_diagonal_caps() {
    let mut v = [[8., -10.], [10., -8.], [-8., 10.], [-10., 8.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]);
    shorten_strip(&mut v, 0., 12., 0., 0.);
    assert_eq!(v.map(|p| [p[0], p[1]]), [[4., -6.], [6., -4.], [-4., 6.], [-6., 4.]]);
}

#[test]
fn fitted_matte_caps_widen_inwards_independent_of_winding() {
    let source = [[8., -10.], [10., -8.], [-8., 10.], [-10., 8.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]);
    let mut centered = source;
    shorten_strip(&mut centered, 0., 13., 0., 3.);
    assert_eq!(centered.map(|p| [p[0], p[1]]), [[3., -6.], [6., -3.], [-3., 6.], [-6., 3.]]);
    let mut right = source;
    shorten_strip(&mut right, 0., 13., 4., 3.);
    assert_eq!(right.map(|p| [p[0], p[1]]), [[2., -6.], [5., -3.], [-4., 6.], [-7., 3.]]);
    let mut left = source;
    left.reverse();
    shorten_strip(&mut left, 0., 13., -4., 3.);
    assert_eq!(left.map(|p| [p[0], p[1]]), [[-5., 3.], [-2., 6.], [7., -3.], [4., -6.]]);
}

// Refit the narrow carrier to both rows. Translate each diagonal by
// its intercept on the carrier midline, preserving its angle and width.
pub(super) fn fit_band(samples: &mut [Sample], width: f32, height: f32, refit_side: Option<f32>) -> bool {
    let Some((base, cuts)) = samples.split_first_mut() else { return false };
    if !base.outline || cuts.is_empty() || cuts.iter().any(|s| s.mode != Mode::Add) {
        return false;
    }
    let Some((l, t, r, b)) = base.path(&[1., 0., 0., 1., 0., 0.]).bounds() else { return false };
    let (sx, sy) = (width / (r - l), height / (b - t));
    if !(0.25..=3.).contains(&sx) || !(1.5..=16.).contains(&sy) {
        return false;
    }
    let (cx, cy) = ((l + r) * 0.5, (t + b) * 0.5);
    for s in cuts {
        let mut left = f32::INFINITY;
        let mut right = f32::NEG_INFINITY;
        for (a, z) in s.vertices.iter().zip(s.vertices.iter().cycle().skip(1)) {
            if (a[1] > cy) != (z[1] > cy) {
                let x = a[0] + (z[0] - a[0]) * (cy - a[1]) / (z[1] - a[1]);
                left = left.min(x);
                right = right.max(x);
            }
        }
        if left >= right || right - left > (r - l) * 0.3 || left > r || right < l {
            s.opacity = 0.;
            continue;
        }
        if let Some(side) = refit_side {
            shorten_strip(&mut s.vertices, cy, height, (left + right) * 0.5 - cx, side);
        }
        let dx = ((left + right) * 0.5 - cx) * (sx - 1.);
        for v in &mut s.vertices {
            v[0] += dx;
        }
    }
    for v in &mut base.vertices {
        v[0] = cx + (v[0] - cx) * sx;
        v[1] = cy + (v[1] - cy) * sy;
        v[2] *= sx;
        v[4] *= sx;
        v[3] *= sy;
        v[5] *= sy;
    }
    true
}

// When every recovered inner plate hides the complete measured strip,
// the estimated anchor supplies no usable coverage. Retain only small
// animated cuts from the outer matte in this preview. Never expose the
// whole carrier, or change an ordinary authored inverse matte.
fn recover_cutouts(samples: &mut Vec<Sample>, inner: usize) {
    if inner == 0 || inner >= samples.len().saturating_sub(1) {
        return;
    }
    let Some((receiver, plates)) = samples.split_first() else { return };
    if !plates.iter().all(|s| s.mode == Mode::Subtract && !s.inverted && s.expansion == 0. && s.feather == 0.) {
        return;
    }
    let Some((l, t, r, b)) = receiver.path(&[1., 0., 0., 1., 0., 0.]).bounds() else { return };
    if r - l < 0.01 || b - t < 0.01 {
        return;
    }
    // Measure net coverage on the receiver itself. Bounding boxes overstate
    // coverage for hollow paths, rotated strips and overlapping siblings.
    let sx = 96. / (r - l);
    let sy = 32. / (b - t);
    let view = [sx, 0., 0., sy, -l * sx, -t * sy];
    let mut shape = Mask::new(96, 32);
    fill_into(&receiver.path(&view), &mut shape, 0., 0.);
    let area = shape.a.iter().sum::<f32>();
    if area < 1. {
        return;
    }
    let residual = |stack: &[Sample]| {
        let mut plane = shape.clone();
        let mut tmp = Mask::new(96, 32);
        for m in stack.iter().filter(|s| s.opacity > 0.) {
            tmp.a.fill(0.);
            fill_into(&m.path(&view), &mut tmp, 0., 0.);
            for (dst, alpha) in plane.a.iter_mut().zip(&tmp.a) {
                *dst *= 1. - m.opacity * alpha;
            }
        }
        plane.a.iter().sum::<f32>() / area
    };
    let (base, detail) = plates.split_at(inner);
    if residual(base) > 0.001 || !(0.75..1.).contains(&residual(detail)) {
        return;
    }
    samples.drain(1..=inner);
    for s in &mut samples[1..] {
        s.mode = Mode::Add;
    }
}

#[test]
fn estimated_cutout_requires_opaque_containment_and_small_outer_overlap() {
    let rect = |x: f32, width: f32| Sample {
        mode: Mode::Subtract,
        outline: false,
        inverted: false,
        opacity: 1.,
        feather: 0.,
        expansion: 0.,
        vertices: [[x, 0.], [x + width, 0.], [x + width, 10.], [x, 10.]].map(|[a, b]| [a, b, 0., 0., 0., 0.]).to_vec(),
    };
    let mut strip = rect(0., 10.);
    strip.mode = Mode::Add;
    strip.outline = true;
    let mut masks = vec![strip, rect(-1., 12.), rect(9., 2.)];
    for mut unsafe_case in [masks.clone(), masks.clone(), masks.clone()].into_iter().enumerate() {
        match unsafe_case.0 {
            0 => unsafe_case.1[1].opacity = 0.5,
            1 => unsafe_case.1[2] = rect(0., 10.),
            _ => unsafe_case.1[1] = rect(1., 10.),
        }
        let prior = unsafe_case.1.clone();
        recover_cutouts(&mut unsafe_case.1, 1);
        assert!(prior == unsafe_case.1);
    }
    recover_cutouts(&mut masks, 1);
    assert_eq!(masks.len(), 2);
    assert!(masks[1].mode == Mode::Add);
    let a = coverage(&masks[1..], &[1., 0., 0., 1., 0., 0.], (0, 0), 10, 10).unwrap();
    assert_eq!(a.a.iter().sum::<f32>(), 10.);
    assert!(!fit_band(&mut masks, 5., 500., Some(0.)));
    assert!(fit_band(&mut masks, 5., 30., Some(0.)));
    assert_eq!(masks[0].vertices[0][..2], [2.5, -10.]);
    assert_eq!(masks[1].vertices[0][..2], [6.5, 0.]);
    assert_eq!(masks[1].vertices[1][0] - masks[1].vertices[0][0], 2.);
}

impl Sample {
    pub(super) fn storage_bytes(&self) -> usize {
        size_of::<Self>() + self.vertices.len() * size_of::<[f32; 6]>()
    }

    pub(super) fn path(&self, m: &Xform) -> Path {
        let mut path = Path::new();
        let mut prev = self.vertices[self.vertices.len() - 1];
        let (x, y) = apply(m, prev[0], prev[1]);
        path.move_to(x, y);
        for &v in &self.vertices {
            let (x, y) = apply(m, v[0], v[1]);
            if prev[4] == 0. && prev[5] == 0. && v[2] == 0. && v[3] == 0. {
                path.line_to(x, y);
            } else {
                let (ax, ay) = apply(m, prev[0] + prev[4], prev[1] + prev[5]);
                let (bx, by) = apply(m, v[0] + v[2], v[1] + v[3]);
                path.cubic_to(ax, ay, bx, by, x, y);
            }
            prev = v;
        }
        path.close();
        path
    }
}

/// Measure edge distance in layer units. For similarity transforms, the
/// existing scanline mask engine can work directly on the tight device raster.
/// For stretched or skewed layers, map samples back to a uniformly scaled
/// coordinate space instead, so horizontal and vertical radii remain correct.
fn edge_coverage(sample: &Sample, path: &Path, m: &Xform, origin: (i32, i32), mask: &mut Mask, budget: &mut EdgeBudget) -> Option<()> {
    use crate::mask::FlatMask;
    use rayon::prelude::*;
    let _distance = super::stage_d::timer(super::stage_d::Field::EdgeDistance);
    let (w, h) = (mask.w, mask.h);
    let scale = filmcraft_text::raster::xform_scale(m);
    if !scale.is_finite() || scale <= 0. || scale > 1_000_000. || w > 32768 || h > 32768 {
        return None;
    }
    let (ox, oy) = (origin.0 as f32, origin.1 as f32);
    let xlen = m[0].hypot(m[1]);
    let ylen = m[2].hypot(m[3]);
    let dot = m[0] * m[2] + m[1] * m[3];
    let uniform = (xlen - ylen).abs() <= scale * 1e-5 && dot.abs() <= scale * scale * 1e-5;
    // Rotate inverse-mapped coordinates into a basis parallel to output
    // scanlines. This preserves local distances and makes every pixel on
    // a row share its y coordinate even under stretch and shear.
    let [step, drift, rise] = if uniform { [1., 0., 1.] } else { row_axes(m, scale)? };
    let mut pts: Vec<_> = path.contours.iter().flatten().map(|&(x, y)| [(x - ox) * step + (y - oy) * drift, (y - oy) * rise]).collect();
    if pts.first() == pts.last() {
        pts.pop();
    }
    if pts.len() < 3 {
        mask.a.clear();
        mask.a.resize(w * h, 0.);
        return Some(());
    }
    if !pts.iter().flatten().all(|p| p.is_finite()) {
        return None;
    }
    let flat = FlatMask {
        pts,
        feather: sample.feather * scale,
        expansion: sample.expansion * scale,
        opacity: 1.,
        inverted: false,
        mode: filmcraft_project::MaskMode::Add,
    };
    // Charge distance tests before entering the per-pixel loop. The scanline
    // path tests edges only on rows within their expanded vertical span.
    let band = flat.expansion.abs() + 0.5 * flat.feather.max(1.) + 1.;
    // Charge the full expanded box even when mask_row can tighten the
    // distance interval on individual rows of a diagonal.
    for (a, b) in flat.pts.iter().zip(flat.pts.iter().cycle().skip(1)) {
        let rows = (((a[1] - b[1]).abs() + 2. * band) / rise.abs() + 2.).ceil().min(h as f32) as usize;
        let cols = (((a[0] - b[0]).abs() + 2. * band) / step + 2.).ceil().min(w as f32) as usize;
        budget.comparisons = budget.comparisons.checked_sub(rows.checked_mul(w)?)?;
        budget.distances = budget.distances.checked_sub(rows.checked_mul(cols)?)?;
    }
    // Each scanline overwrites the full row, including saturated runs.
    // Reuse a prior mask's allocation without clearing its contents.
    mask.a.resize(w * h, 0.);
    mask.a.par_chunks_mut(w).with_min_len(8).enumerate().for_each_init(crate::mask::Scanline::default, |scratch, (row, line)| {
        let y = row as f32 + 0.5;
        crate::mask::mask_row(&flat, y * rise, y * drift, step, line, scratch);
        if uniform {
            // A single additive mask starts at zero. Keep coverage's clamp
            // without allocating and combining a temporary row.
            line.iter_mut().for_each(|v| *v = v.clamp(0., 1.));
        }
    });
    Some(())
}

// Shared by every mask on a layer. Bounding-box checks are cheaper
// than distance samples, but still need a separate cumulative cap.
struct EdgeBudget {
    comparisons: usize,
    distances: usize,
}

fn row_axes(m: &Xform, scale: f32) -> Option<[f32; 3]> {
    let [a, b, c, d, _, _] = super::invert_xform(m)?;
    let length = a.hypot(b);
    let axes = [length * scale, (a * c + b * d) / length * scale, (a * d - b * c) / length * scale];
    (axes.iter().all(|v| v.is_finite()) && axes[0] > 0. && axes[2] != 0.).then_some(axes)
}

#[test]
fn transformed_mask_scanlines_match_point_samples() {
    use crate::mask::{FlatMask, coverage_at, mask_row};
    let mut flat = FlatMask {
        pts: vec![[1., 2.], [12., 1.], [8., 7.], [3., 9.]],
        feather: 3.,
        expansion: 0.25,
        opacity: 1.,
        inverted: false,
        mode: filmcraft_project::MaskMode::Add,
    };
    for m in [[2., 0.5, -0.25, 1., 3., 4.], [-1., 0.5, 0.25, 2., 14., 1.]] {
        let [step, drift, rise] = row_axes(&m, 1.).unwrap();
        let inv = super::invert_xform(&m).unwrap();
        let orig = flat.pts.clone();
        flat.pts = orig
            .iter()
            .map(|&[x, y]| {
                let (u, v) = apply(&m, x, y);
                [u * step + v * drift, v * rise]
            })
            .collect();
        let rotated = flat.clone();
        flat.pts = orig;
        for row in 0..24 {
            let y = row as f32 + 0.5;
            let mut pixels = [0.; 32];
            mask_row(&rotated, y * rise, y * drift, step, &mut pixels, &mut crate::mask::Scanline::default());
            for (x, p) in pixels.iter().enumerate() {
                let (u, v) = apply(&inv, x as f32 + 0.5, y);
                let reference = coverage_at(std::slice::from_ref(&flat), u, v).unwrap();
                assert!((p - reference).abs() < 0.0001);
            }
        }
    }
}

/// Rasterize one path at a time into a reusable scratch plane. Never allocate
/// from the mask's own bounds, which may extend far beyond the image.
pub(super) fn coverage(samples: &[Sample], m: &Xform, origin: (i32, i32), w: usize, h: usize) -> Option<Mask> {
    let first = samples.first()?;
    let area = w.checked_mul(h)?;
    if area == 0 || area > 16 << 20 || area.checked_mul(samples.len())? > 128 << 20 {
        return None;
    }
    // Keep the same edge budget and draw a lone mask into the returned
    // plane. Combine against its constant initial value in place.
    let mut distance_budget = EdgeBudget { comparisons: 2usize << 30, distances: 512usize << 20 };
    if samples.len() == 1 {
        if matches!(first.mode, Mode::SubtractPair | Mode::PairAdd | Mode::PairMatte) {
            return None;
        }
        use rayon::prelude::*;
        let path = first.path(m);
        let edges: usize = path.contours.iter().map(Vec::len).sum();
        if edges.checked_mul(h)? > 64usize << 20 {
            return None;
        }
        let mut out = Mask { w, h, a: Vec::new() };
        if first.feather != 0. || first.expansion != 0. {
            edge_coverage(first, &path, m, origin, &mut out, &mut distance_budget)?;
        } else {
            out.a.resize(area, 0.);
            fill_into(&path, &mut out, -(origin.0 as f32), -(origin.1 as f32));
        }
        if first.opacity != 1. || first.inverted || matches!(first.mode, Mode::Subtract) {
            out.a.par_chunks_mut(16384).for_each(|chunk| {
                for v in chunk {
                    let alpha = first.opacity * if first.inverted { 1. - *v } else { *v };
                    *v = match first.mode {
                        Mode::Add => 0. + alpha,
                        Mode::Subtract | Mode::SubtractPair | Mode::PairAdd | Mode::PairMatte => 1. - alpha,
                        Mode::Intersect => alpha,
                    };
                }
            });
        }
        return Some(out);
    }
    let mut out = Mask::new(w, h);
    if matches!(first.mode, Mode::Subtract | Mode::SubtractPair | Mode::Intersect) {
        out.a.fill(1.)
    }
    let mut scratch = Mask { w, h, a: Vec::new() };
    let mut child = None;
    let mut budget = 64usize << 20;
    for sample in samples {
        let path = sample.path(m);
        let edges: usize = path.contours.iter().map(Vec::len).sum();
        budget = budget.checked_sub(edges.checked_mul(h)?)?;
        if sample.feather == 0. && sample.expansion == 0. {
            scratch.a.clear();
            scratch.a.resize(area, 0.);
            fill_into(&path, &mut scratch, -(origin.0 as f32), -(origin.1 as f32));
        } else {
            edge_coverage(sample, &path, m, origin, &mut scratch, &mut distance_budget)?;
        }
        combine(&mut out.a, &mut scratch.a, sample, &mut child)?;
    }
    child.is_none().then_some(out)
}

struct Pair {
    child: Vec<f32>,
    matte: Option<Vec<f32>>,
}

fn combine(out: &mut [f32], scratch: &mut Vec<f32>, sample: &Sample, child: &mut Option<Pair>) -> Option<()> {
    let alpha = |b: f32| sample.opacity * if sample.inverted { 1. - b } else { b };
    if let Some(mut pair) = child.take() {
        // Union the individual shapes before applying an inverse. Repeating
        // the outer subtraction would darken overlapping partial coverage.
        let union = |dst: &mut [f32], src: &[f32]| {
            for (d, b) in dst.iter_mut().zip(src) {
                *d += (1. - *d) * alpha(*b);
            }
        };
        match sample.mode {
            Mode::PairAdd if pair.matte.is_none() => union(&mut pair.child, scratch),
            Mode::PairMatte => union(pair.matte.get_or_insert_with(|| vec![0.; out.len()]), scratch),
            Mode::Intersect | Mode::Subtract => {
                for (i, ((a, b), c)) in out.iter_mut().zip(scratch.iter()).zip(pair.child).enumerate() {
                    let prior = pair.matte.as_ref().map_or(0., |v| v[i]);
                    let k = prior + (1. - prior) * alpha(*b);
                    *a *= 1. - c * if sample.mode == Mode::Subtract { 1. - k } else { k };
                }
                return Some(());
            }
            _ => return None,
        }
        *child = Some(pair);
    } else if sample.mode == Mode::SubtractPair {
        for b in scratch.iter_mut() {
            *b = alpha(*b);
        }
        *child = Some(Pair { child: std::mem::take(scratch), matte: None });
    } else {
        for (a, &b) in out.iter_mut().zip(scratch.iter()) {
            let k = alpha(b);
            *a = match sample.mode {
                Mode::Add => *a + (1. - *a) * k,
                Mode::Subtract => *a * (1. - k),
                Mode::Intersect => *a * k,
                Mode::SubtractPair | Mode::PairAdd | Mode::PairMatte => return None,
            };
        }
    }
    Some(())
}

/// Apply alpha once to premultiplied artwork. A drop shadow, computed from
/// the clipped silhouette, can extend beyond the original mask.
pub(super) fn finish(px: &mut [f32], mask: &Mask, shadow: Option<(Mask, [f32; 4])>) {
    use rayon::prelude::*;
    // Apply the shadow behind the clipped pixel while its four channels
    // are still hot. Compute coverage first, including the source alpha.
    if let Some((sh, c)) = &shadow
        && sh.a.len() == mask.a.len()
    {
        let paint = |pixels: &mut [[f32; 4]], alpha: &[f32], shade: &[f32]| {
            for ((p, &a), &s) in pixels.iter_mut().zip(alpha).zip(shade) {
                p.iter_mut().for_each(|v| *v *= a);
                let k = (1. - p[3]) * s;
                for i in 0..4 {
                    p[i] += c[i] * k;
                }
            }
        };
        let pixels = px.as_chunks_mut::<4>().0;
        if pixels.len() <= 1 << 20 {
            paint(pixels, &mask.a, &sh.a);
        } else {
            pixels.par_chunks_mut(16384).zip(mask.a.par_chunks(16384)).zip(sh.a.par_chunks(16384)).for_each(|((px, a), s)| paint(px, a, s));
        }
        return;
    }
    px.par_chunks_mut(4 * 16384).zip(mask.a.par_chunks(16384)).for_each(|(pixels, alpha)| {
        for (p, &a) in pixels.as_chunks_mut::<4>().0.iter_mut().zip(alpha) {
            p.iter_mut().for_each(|v| *v *= a);
        }
    });
    if let Some((sh, c)) = shadow {
        for (p, &a) in px.as_chunks_mut::<4>().0.iter_mut().zip(&sh.a) {
            let k = (1. - p[3]) * a;
            for i in 0..4 {
                p[i] += c[i] * k
            }
        }
    }
}

#[test]
fn clipped_shadow_matches_two_pass_paint_bitwise_at_both_worker_sizes() {
    let color = [0.13, 0.29, 0.07, 0.6];
    let source = [0.28_f32, 0.1, -0., 0.7];
    for (w, h) in [(7, 3), (4097, 257)] {
        let mut mask = Mask::new(w, h);
        let mut shadow = Mask::new(w, h);
        let mut px = source.repeat(w * h);
        let shadow_at = |i: usize| (i % 13) as f32 / 12.;
        for (i, (m, s)) in mask.a.iter_mut().zip(&mut shadow.a).enumerate() {
            *m = (i % 6) as f32 / 5.;
            *s = shadow_at(i);
        }
        finish(&mut px, &mask, Some((shadow, color)));
        for (i, p) in px.as_chunks::<4>().0.iter().enumerate() {
            let mut expected = source.map(|v| v * mask.a[i]);
            let k = (1. - expected[3]) * shadow_at(i);
            for j in 0..4 {
                expected[j] += color[j] * k;
            }
            assert_eq!(p.map(f32::to_bits), expected.map(f32::to_bits));
        }
    }
}

#[test]
fn inverse_child_preserves_the_hole_and_prior_coverage() {
    let sample = |mode, opacity| Sample {
        outline: false,
        mode,
        inverted: false,
        opacity,
        feather: 0.,
        expansion: 0.,
        vertices: [[0., 0.], [8., 0.], [8., 8.], [0., 8.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]).to_vec(),
    };
    let m = [1., 0., 0., 1., 0., 0.];
    let group = [sample(Mode::SubtractPair, 0.5), sample(Mode::PairAdd, 0.5), sample(Mode::PairMatte, 0.5), sample(Mode::Subtract, 0.5)];
    assert_eq!(coverage(&group, &m, (0, 0), 8, 8).unwrap().a[36], 1. - 0.75 * 0.25);
    assert!(coverage(&group[1..], &m, (0, 0), 8, 8).is_none());
    for (mode, expected) in [(Mode::Intersect, 0.4375), (Mode::Subtract, 0.3125)] {
        let stack = [sample(Mode::Intersect, 0.5), sample(Mode::SubtractPair, 0.5), sample(mode, 0.25)];
        assert!(coverage(&stack[..2], &m, (0, 0), 8, 8).is_none());
        let mask = coverage(&stack, &m, (0, 0), 8, 8).unwrap();
        assert_eq!(mask.a[36], expected);
    }
}
#[test]
fn single_feathered_mask_matches_stack_with_neutral_layer() {
    let sample = |mode, inverted, opacity| Sample {
        outline: false,
        mode,
        inverted,
        opacity,
        feather: 3.5,
        expansion: -0.5,
        vertices: [[0., 0.], [30., 7.], [4., 16.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]).to_vec(),
    };
    for m in [[1., 0., 0., 1., 0., 0.], [1.2, -0.25, 0.1, 0.75, 0., 3.]] {
        for mode in [Mode::Add, Mode::Subtract, Mode::Intersect] {
            for inverted in [true, false] {
                let stack = [sample(mode, inverted, 0.375), sample(Mode::Add, false, 0.)];
                let single = coverage(&stack[..1], &m, (-2, -2), 40, 22).unwrap();
                let combined = coverage(&stack, &m, (-2, -2), 40, 22).unwrap();
                assert_eq!(single.a, combined.a);
            }
        }
    }
}

#[test]
fn fitted_text_matte_preserves_hidden_start_and_encloses_wider_text() {
    let key = |tick, w| Key {
        tick,
        vertices: [[0., 0.], [w, 0.], [w, 50.], [0., 50.]].map(|[x, y]| [x, y, 0., 0., 0., 0.]).to_vec(),
        opacity: 1.,
        feather: 0.,
        expansion: 0.,
    };
    let track = Track { mode: Mode::Intersect, inverted: false, keys: vec![key(0, 0.), key(10, 80.)] };
    let fitted = |t| {
        let mut s = track.sample(t).unwrap();
        fit_text(&track, &mut s, [-20., -8., 120., 45.]);
        s.vertices
    };
    let mut hidden = track.sample(10).unwrap();
    let original = hidden.vertices.clone();
    fit_text(&track, &mut hidden, [0., 49., 150., 90.]);
    assert_eq!(hidden.vertices, original);
    let start = fitted(0);
    assert_eq!(start[0][0], start[1][0]);
    let end = fitted(10);
    assert!(end[0][0] < -20. && end[1][0] > 120. && end[0][1] < -8.);
    assert!((fitted(5)[1][0] - (end[0][0] + end[1][0]) * 0.5).abs() < 0.001);
}

#[test]
fn projected_mask_is_removed_once_without_stripping_the_leaf_outline() {
    use filmcraft_geom::Vec2;
    use filmcraft_project::{Param, graphic::new_shape_layer};
    let mut leaf = new_shape_layer(0, Vec2::new(10., 10.), Vec2::new(20., 20.), vec![]);
    let keys = r#"[{"tick":0,"vertices":[[0,0,0,0,0,0],[10,0,0,0,0,0],[5,5,0,0,0,0]]}]"#;
    let json = format!(r#"[{{"mode":"add","keys":{keys}}},{{"mode":"intersect","keys":{keys}}}]"#);
    leaf.params.insert("fc_native_mask".into(), Param::new(ParamValue::Text(json)));
    leaf.params.insert("fc_vector_outline".into(), Param::new(ParamValue::Bool(true)));
    let spec = super::eval_layer(&leaf, Tick::ZERO, (20, 20)).unwrap();
    let read = |skip: &[usize]| at_skipping(&leaf, Tick::ZERO, &spec, skip);
    assert_eq!(read(&[]).unwrap().len(), 2);
    let kept = read(&[1]).unwrap();
    assert!(kept.len() == 1 && kept[0].outline);
    assert!(read(&[0]).is_none() && read(&[2]).is_none() && read(&[1, 1]).is_none());
}

#[test]
fn reject_bad_geometry_before_sharing_tracks() {
    for bad in [r#"[{"mode":"add","keys":[]}]"#, r#"[{"mode":"add","keys":[{"tick":0,"vertices":[[0,0,0,0,0,0]]}]}]"#] {
        assert!(tracks(bad).is_none());
    }
}

// Only a single positive region followed by intersections can be
// bounded this way. A subtraction may leave the whole host visible.
pub(super) fn clip_bounds(masks: &[Sample], m: &Xform, mut bounds: [f32; 4]) -> Option<[f32; 4]> {
    let mut clipped = false;
    for mask in masks.iter().filter(|s| !s.outline) {
        if mask.inverted || mask.expansion != 0. || mask.feather != 0. || !(mask.mode == Mode::Intersect || (!clipped && mask.mode == Mode::Add)) {
            return None;
        }
        let (l, t, r, b) = mask.path(m).bounds()?;
        bounds = [bounds[0].max(l), bounds[1].max(t), bounds[2].min(r), bounds[3].min(b)];
        clipped = true;
    }
    (clipped && bounds[2] > bounds[0] && bounds[3] > bounds[1]).then_some(bounds)
}

#[test]
fn backing_bounds_intersect_host_and_positive_masks_only() {
    let rect = |mode, x| Sample {
        mode,
        outline: false,
        inverted: false,
        opacity: 1.,
        feather: 0.,
        expansion: 0.,
        vertices: [[0., 0.], [12., 0.], [12., 8.], [0., 8.]].map(|[u, v]| [x + u, v, 0., 0., 0., 0.]).to_vec(),
    };
    let m = [1., 0., 0., 1., 2., 1.];
    let host = [0., 2., 24., 12.];
    let bounds = |mode| clip_bounds(&[rect(Mode::Add, 0.), rect(mode, 4.)], &m, host);
    assert_eq!(bounds(Mode::Intersect), Some([6., 2., 14., 9.]));
    assert_eq!(bounds(Mode::Add), None);
    assert_eq!(bounds(Mode::Subtract), None);
}
