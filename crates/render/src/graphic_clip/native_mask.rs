//! Closed cubic alpha masks in layer pixels. A vertex stores the anchor and
//! incoming and outgoing handle offsets. Keys are in remapped graphic ticks.
use super::{EffectInstance, Hash, Hasher, Mask, Tick, Xform, apply, fill_into};
use filmcraft_project::ParamValue;
use filmcraft_text::Path;
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize, Hash)]
#[serde(rename_all = "lowercase")]
enum Mode {
    Add,
    Subtract,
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
}

fn opaque() -> f32 {
    1.
}

pub(super) struct Sample {
    mode: Mode,
    inverted: bool,
    opacity: f32,
    vertices: Vec<[f32; 6]>,
}

impl Hash for Sample {
    fn hash<H: Hasher>(&self, h: &mut H) {
        self.mode.hash(h);
        self.inverted.hash(h);
        self.opacity.to_bits().hash(h);
        self.vertices.len().hash(h);
        for v in self.vertices.iter().flatten() {
            v.to_bits().hash(h);
        }
    }
}

impl Track {
    fn sample(&self, tick: i64) -> Option<Sample> {
        let n = self.keys.first()?.vertices.len();
        if !(2..=512).contains(&n)
            || self.keys.len() > 256
            || self.keys.windows(2).any(|w| w[0].tick >= w[1].tick)
            || self
                .keys
                .iter()
                .any(|k| k.vertices.len() != n || !(0.0..=1.0).contains(&k.opacity) || !k.vertices.iter().flatten().all(|x| x.abs() <= 1_000_000.))
        {
            return None;
        }
        let i = self.keys.partition_point(|k| k.tick <= tick);
        let a = self.keys.get(i.saturating_sub(1))?;
        let b = self.keys.get(i).unwrap_or(a);
        let u = if a.tick == b.tick { 0. } else { (tick.abs_diff(a.tick) as f64 / b.tick.abs_diff(a.tick) as f64) as f32 };
        let lerp = |x: f32, y: f32| x + (y - x) * u;
        let vertices = a.vertices.iter().zip(&b.vertices).map(|(p, q)| std::array::from_fn(|j| lerp(p[j], q[j]))).collect();
        Some(Sample { mode: self.mode, inverted: self.inverted, opacity: lerp(a.opacity, b.opacity), vertices })
    }
}

pub(super) fn at(layer: &EffectInstance, t: Tick) -> Option<Vec<Sample>> {
    let Some(p) = layer.params.get("fc_native_mask") else { return Some(Vec::new()) };
    let ParamValue::Text(json) = &p.value else { return None };
    if json.len() > 1 << 20 {
        return None;
    }
    let tracks: Vec<Track> = serde_json::from_str(json).ok()?;
    if !(1..=16).contains(&tracks.len()) {
        return None;
    }
    tracks.iter().map(|track| track.sample(t.0)).collect()
}

impl Sample {
    fn path(&self, m: &Xform) -> Path {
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

/// Rasterize one path at a time into a reusable scratch plane. Never allocate
/// from the mask's own bounds, which may extend far beyond the image.
pub(super) fn coverage(samples: &[Sample], m: &Xform, origin: (i32, i32), w: usize, h: usize) -> Option<Mask> {
    let first = samples.first()?;
    let area = w.checked_mul(h)?;
    if area > 16 << 20 || area.checked_mul(samples.len())? > 128 << 20 {
        return None;
    }
    let mut out = Mask::new(w, h);
    if matches!(first.mode, Mode::Subtract | Mode::Intersect) {
        out.a.fill(1.)
    }
    let mut scratch = Mask::new(w, h);
    let mut budget = 64usize << 20;
    for sample in samples {
        let path = sample.path(m);
        let edges: usize = path.contours.iter().map(Vec::len).sum();
        budget = budget.checked_sub(edges.checked_mul(h)?)?;
        scratch.a.fill(0.);
        fill_into(&path, &mut scratch, -(origin.0 as f32), -(origin.1 as f32));
        for (a, &b) in out.a.iter_mut().zip(&scratch.a) {
            let alpha = sample.opacity * if sample.inverted { 1. - b } else { b };
            *a = match sample.mode {
                Mode::Add => *a + (1. - *a) * alpha,
                Mode::Subtract => *a * (1. - alpha),
                Mode::Intersect => *a * alpha,
            };
        }
    }
    Some(out)
}

/// Apply alpha once to premultiplied artwork. A drop shadow, computed from
/// the clipped silhouette, can extend beyond the original mask.
pub(super) fn finish(px: &mut [f32], mask: &Mask, shadow: Option<(Mask, [f32; 4])>) {
    for (p, &a) in px.as_chunks_mut::<4>().0.iter_mut().zip(&mask.a) {
        p.iter_mut().for_each(|v| *v *= a);
    }
    if let Some((sh, c)) = shadow {
        for (p, &a) in px.as_chunks_mut::<4>().0.iter_mut().zip(&sh.a) {
            let k = (1. - p[3]) * a;
            for i in 0..4 {
                p[i] += c[i] * k
            }
        }
    }
}
