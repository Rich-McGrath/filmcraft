//! Sample precomposition transforms in their local coordinate systems.
//! Placement and user edits remain in FilmCraft's ordinary layer fields.
use super::{Affine, Arc, EffectInstance, LayerSpec, Tick, Vec2, native_mask, nested, xform};
use filmcraft_project::ParamValue;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

type Motion = Vec<(i64, [f64; 7])>;
type Store = VecDeque<(String, Arc<Motion>)>;
fn motion(json: &str) -> Option<Arc<Motion>> {
    static CURVES: OnceLock<Mutex<Store>> = OnceLock::new();
    if json.len() > 1 << 20 {
        return None;
    }
    let cache = CURVES.get_or_init(Default::default);
    if let Some((_, curve)) = cache.lock().ok()?.iter().find(|(s, _)| s == json) {
        return Some(curve.clone());
    }
    let curve: Motion = serde_json::from_str(json).ok()?;
    if !(1..=4096).contains(&curve.len())
        || curve.windows(2).any(|w| w[0].0 >= w[1].0)
        || curve.iter().any(|(_, v)| v.iter().any(|x| !x.is_finite() || x.abs() > 1e7))
    {
        return None;
    }
    let result = Arc::new(curve);
    let mut cache = cache.lock().ok()?;
    if let Some((_, curve)) = cache.iter().find(|(s, _)| s == json) {
        return Some(curve.clone());
    }
    let size = |s: &str, c: &Motion| s.len() + c.capacity() * size_of::<(i64, [f64; 7])>();
    let cost = size(json, &result);
    let mut bytes = cache.iter().map(|(s, c)| size(s, c)).sum::<usize>();
    while cache.len() >= 256 || bytes + cost > 16 << 20 {
        let (s, c) = cache.pop_back()?;
        bytes -= size(&s, &c);
    }
    cache.push_front((json.to_owned(), result.clone()));
    Some(result)
}

pub(super) fn sample(json: &str, t: Tick) -> Option<Affine> {
    let curve = motion(json)?;
    let i = curve.partition_point(|k| k.0 <= t.0);
    let (a, mut data) = curve[i.saturating_sub(1)];
    if i != 0
        && let Some((b, end)) = curve.get(i)
    {
        let f = (i128::from(t.0) - i128::from(a)) as f64 / (i128::from(*b) - i128::from(a)) as f64;
        for (v, next) in data.iter_mut().zip(end) {
            *v += (*next - *v) * f;
        }
    }
    let [x, y, ax, ay, sx, sy, r] = data;
    Some(Affine::motion(Vec2::new(x, y), Vec2::new(sx / 100., sy / 100.), r, Vec2::new(ax, ay)))
}

pub(super) struct Space {
    correction: Affine,
    pub(super) skip: Vec<usize>,
    pub(super) clips: Vec<Option<nested::Clip>>,
}
fn bounded(m: &Affine) -> bool {
    [m.a, m.b, m.c, m.d, m.e, m.f].iter().all(|v| v.is_finite() && v.abs() <= 1e8)
}
// Box radius is authored in the child canvas. Swap axes for a quarter
// turn. A rotated anisotropic kernel cannot be represented by row/column
// passes, so do not silently point it in a different direction.
fn box_filter(e: &EffectInstance, t: Tick, i: usize, m: Affine) -> Option<nested::Blur> {
    let radius = e.params.get(&format!("fc_box_radius_{i}"))?.value_at(t).as_f64()?;
    if !radius.is_finite() || radius <= 0. {
        return None;
    }
    let ParamValue::Text(data) = &e.params.get(&format!("fc_box_config_{i}"))?.value else { return None };
    if data.len() > 128 {
        return None;
    }
    let (iterations, axes, repeat, [w, h]): (u8, u8, bool, [u16; 2]) = serde_json::from_str(data).ok()?;
    let normal = m.b.abs() < 1e-7 && m.c.abs() < 1e-7;
    let swapped = m.a.abs() < 1e-7 && m.d.abs() < 1e-7;
    if !(normal || swapped) || !(1..=3).contains(&axes) || w == 0 || h == 0 {
        return None;
    }
    let extent = |u, v| (if axes & 1 != 0 { u } else { 0. }) + (if axes & 2 != 0 { v } else { 0. });
    let x = extent(m.a.abs(), m.c.abs()) * radius;
    let y = extent(m.b.abs(), m.d.abs()) * radius;
    let edge = repeat.then(|| {
        let p = m.apply(Vec2::new(f64::from(w), f64::from(h)));
        [m.e.min(p.x), m.f.min(p.y), m.e.max(p.x), m.f.max(p.y)].map(|v| v.round() as i32)
    });
    nested::Blur::new(x as f32, y as f32, iterations, edge)
}

impl Space {
    pub(super) fn read(e: &EffectInstance, t: Tick, spec: &LayerSpec, depth: usize, canvas: (u32, u32), view: impl Fn(usize) -> Affine) -> Option<Self> {
        if !(1..=8).contains(&depth) {
            return None;
        }
        let text = |key: &str| match &e.params.get(key)?.value {
            ParamValue::Text(s) => Some(s.as_str()),
            _ => None,
        };
        let local = sample(text("fc_nested_local")?, t)?;
        let mut base = sample(text("fc_nested_base")?, t)?;
        if let Some(g) = &spec.appearance.grid {
            base.c += base.a * g.shear;
            base.d += base.b * g.shear;
        }
        let source = e.params.get("fc_nested_canvas")?.value.as_vec2()?;
        let fit = canvas_fit(source, canvas)?;
        let mut parent = Affine::IDENTITY;
        let mut clips = Vec::with_capacity(depth);
        for i in 0..depth {
            parent = parent.then_apply(&sample(text(&format!("fc_nested_motion_{i}"))?, t)?);
            if !bounded(&parent) {
                return None;
            }
            let mask_key = format!("fc_nested_mask_{i}");
            if !e.params.contains_key(&mask_key) && !e.params.contains_key(&format!("fc_box_radius_{i}")) {
                clips.push(None);
                continue;
            }
            let matrix = view(i).then_apply(&fit).then_apply(&parent);
            let blur = box_filter(e, t, i, matrix);
            let clip = if e.params.contains_key(&mask_key) || blur.is_some() {
                if !bounded(&matrix) {
                    return None;
                }
                let masks = if e.params.contains_key(&mask_key) { native_mask::group(text(&mask_key)?, t)? } else { Vec::new() };
                Some(nested::Clip { matrix: xform(&matrix), masks, blur })
            } else {
                None
            };
            clips.push(clip);
        }
        let skip = indices(text("fc_nested_skip")?)?;
        if skip.len() != clips.iter().flatten().map(|c| c.masks.len()).sum::<usize>() {
            return None;
        }
        // Mapped controls include fit, pins, title layout and user offsets.
        // Remove just the imported projection before applying local motion.
        let correction = base.inverse()?.then_apply(&parent).then_apply(&local);
        bounded(&correction).then_some(Self { correction, skip, clips })
    }
    // A backdrop-dependent grid already paints as one independent pass.
    // Sample its original parent mask during grid integration. Preserve
    // the post-composite clip for effects that can spread beyond the ink.
    pub(super) fn grid_clip(&mut self, e: &EffectInstance, t: Tick, spec: &LayerSpec) -> Option<nested::Clip> {
        let ap = &spec.appearance;
        if ap.grid.is_none()
            || !super::passthrough(e, t, spec)
            || !ap.strokes.is_empty()
            || ap.shadow.is_some()
            || ap.background.is_some()
            || ap.gradient.is_some()
            || self.clips.iter().flatten().any(|c| c.blur.is_some())
            || self.clips.iter().flatten().count() != 1
        {
            return None;
        }
        self.clips.iter_mut().find_map(Option::take)
    }

    pub(super) fn transform(&self, spec: &LayerSpec) -> Affine {
        let m = super::layer_matrix(spec);
        let a = spec.transform.anchor;
        m.then_apply(&Affine::translate(a.x, a.y)).then_apply(&self.correction).then_apply(&Affine::translate(-a.x, -a.y))
    }
}
fn indices(raw: &str) -> Option<Vec<usize>> {
    if raw.len() > 47 {
        return None;
    }
    let mut result = Vec::new();
    if !raw.is_empty() {
        for s in raw.split(',') {
            let i = s.parse::<usize>().ok()?;
            if i >= 16 || result.contains(&i) {
                return None;
            }
            result.push(i);
        }
    }
    Some(result)
}
fn canvas_fit(source: Vec2, (w, h): (u32, u32)) -> Option<Affine> {
    if ![source.x, source.y].iter().all(|v| (1.0..=16384.).contains(v)) {
        return None;
    }
    let (w, h) = (f64::from(w), f64::from(h));
    let s = (w / source.x).min(h / source.y);
    Some(Affine::translate((w - source.x * s) / 2., (h - source.y * s) / 2.).then_apply(&Affine::scale(s, s)))
}
