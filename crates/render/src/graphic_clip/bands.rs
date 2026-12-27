use super::{Arc, Blend, EffectInstance, LayerContent, LayerRaster, LayerSpec, text_ink_bounds};

pub(super) fn old_carrier(e: &EffectInstance, s: &LayerSpec) -> bool {
    matches!(s.content, LayerContent::Shape(_))
        && s.appearance.strokes.is_empty()
        && !e.params.contains_key("fc_rebased_strips")
        && !e.params.contains_key("fc_stroke_link")
        && ["fc_vector_outline", "fc_text_group_decoration", "fc_native_mask", "fc_nested_skip"].iter().all(|k| e.params.contains_key(*k))
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    pub size: (f32, f32),
    pub refit: bool,
    pub side: f32,
    pub ink: [f64; 4],
}

pub(super) fn layout(effects: &[EffectInstance], layers: &[(usize, LayerSpec)]) -> Option<Layout> {
    if !layers.iter().any(|(i, s)| s.enabled && s.transform.opacity > 0. && effects[*i].params.contains_key("fc_cutout_band")) {
        return None;
    }
    let mut height = 0_f64;
    let mut refit = false;
    let mut bounds = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (i, s) in layers {
        let e = &effects[*i];
        if !s.enabled
            || s.transform.opacity <= 0.
            || !matches!(s.content, LayerContent::Text(_))
            || !e.params.contains_key("fc_text_instance")
            || e.params.contains_key("fc_pass_shift")
        {
            continue;
        }
        if let LayerContent::Text(text) = &s.content
            && let Some(filmcraft_project::ParamValue::Text(original)) = e.params.get("fc_fitted_source").map(|p| &p.value)
        {
            refit |= text.text != *original
                || ["font", "font_style", "size", "tracking", "caps"]
                    .iter()
                    .any(|key| e.params.get(&format!("fc_fitted_{key}")).is_some_and(|stored| e.params.get(*key) != Some(stored)));
        }
        let [l, t, r, b] = text_ink_bounds(s)?;
        bounds = [bounds[0].min(l), bounds[1].min(t), bounds[2].max(r), bounds[3].max(b)];
        height = height.max(b - t);
    }
    if !(1.0..=16384.).contains(&height) {
        return None;
    }
    let width = bounds[2] - bounds[0];
    let side = super::group::corners::side(width, height);
    // Aligned outer passes already carry chromatic fringes and compound
    // opacity. Keep them in place until row fitting moves their intercepts.
    let span = bounds[3] - bounds[1];
    let extent = if refit { (span + 2. * side).max(width * 0.5) } else { span + 2. * side };
    Some(Layout { size: ((width + 2. * side) as f32, extent as f32), refit, side: side as f32, ink: bounds })
}

// A pass may have several projections (inside the text block and
// outside it). Union their coverage once, then paint independent passes
// in their original order, even when they share an editable swatch.
struct Pass<'a> {
    id: usize,
    fragments: Vec<&'a LayerRaster>,
}

impl Pass<'_> {
    fn union_row(&self, row: &mut [f32], x: i32, y: i32) {
        row.fill(0.);
        let out = row.as_chunks_mut::<4>().0;
        for r in &self.fragments {
            let sy = y - r.y;
            if sy < 0 || sy >= r.img.h as i32 {
                continue;
            }
            let left = x.max(r.x);
            let right = (x + out.len() as i32).min(r.x + r.img.w as i32);
            if left >= right {
                continue;
            }
            let start = sy as usize * r.img.w + (left - r.x) as usize;
            let source = &r.img.px.as_chunks::<4>().0[start..start + (right - left) as usize];
            let dest = &mut out[(left - x) as usize..(right - x) as usize];
            for (s, d) in source.iter().zip(dest) {
                if s[3] >= d[3] {
                    *d = *s;
                }
            }
        }
    }
}

pub(super) fn legacy_knockout(text: &[Arc<LayerRaster>], bands: &[Arc<LayerRaster>], w: usize, h: usize) -> Option<Arc<LayerRaster>> {
    let single: Vec<_> = bands.iter().map(|band| (0, Arc::clone(band))).collect();
    knockout(text, &single, &[], w, h)
}

pub(super) fn knockout(
    text: &[Arc<LayerRaster>],
    bands: &[(usize, Arc<LayerRaster>)],
    extensions: &[(usize, Arc<LayerRaster>)],
    w: usize,
    h: usize,
) -> Option<Arc<LayerRaster>> {
    use rayon::prelude::*;
    if bands.is_empty() || text.is_empty() || text.iter().any(|r| r.blend != Blend::Normal) {
        return None;
    }
    let mut passes: Vec<Pass<'_>> = Vec::new();
    for (id, band) in bands {
        if let Some(p) = passes.iter_mut().find(|p| p.id == *id) {
            p.fragments.push(band);
        } else {
            passes.push(Pass { id: *id, fragments: vec![band] });
        }
    }
    let mut all = text.to_vec();
    all.extend(bands.iter().map(|(_, r)| r.clone()));
    for (id, extra) in extensions {
        if let Some(p) = passes.iter_mut().find(|p| p.id == *id) {
            p.fragments.push(extra);
            all.push(extra.clone());
        }
    }
    let [x, y, right, bottom] = super::tight_bounds(&all, w, h)?;
    let (width, height) = ((right - x) as usize, (bottom - y) as usize);
    if width > (16 << 20) / height {
        return None;
    }
    let mut img = super::Image::new(width, height);
    // These glyphs already include shaping, animated substitutions,
    // opacity, transforms and nested clips for this exact frame.
    super::compose_rows(&mut img, text, -x, -y, [0, 0, right - x, bottom - y]);
    let painted = img
        .px
        .par_chunks_mut(4 * width)
        .enumerate()
        .map_init(
            || {
                (
                    super::Image::new(width, 1),
                    LayerRaster { x: 0, y: 0, img: super::Image::new(width, 1), blend: Blend::Normal, encoded_over: false },
                    vec![[1.0_f32, 1., 0.]; if passes.len() == 3 { width } else { 0 }],
                )
            },
            |(matte, line, joint), (index, ink)| {
                matte.px.fill(0.);
                joint.fill([1., 1., 0.]);
                for pass in &passes {
                    pass.union_row(&mut line.img.px, x, y + index as i32);
                    for ([all, low, high], sample) in joint.iter_mut().zip(line.img.px.as_chunks::<4>().0) {
                        *all *= sample[3];
                        *low = low.min(sample[3]);
                        *high = high.max(sample[3]);
                    }
                    line.blend = pass.fragments[0].blend;
                    line.encoded_over = pass.fragments[0].encoded_over;
                    super::composite_row(&mut matte.px, line, 0, 0, 0..width as i32);
                }
                // Exclusive coverage: a fully opaque band punches through the
                // glyph, and fractional alpha retains the corresponding fade.
                let mut painted = false;
                for (i, (p, s)) in ink.as_chunks_mut::<4>().0.iter_mut().zip(matte.px.as_chunks::<4>().0).enumerate() {
                    if s[3] <= 0. {
                        continue;
                    }
                    painted = true;
                    let a = p[3];
                    // A glyph under three coinciding color passes is
                    // fully knocked out only where all three paints cut
                    // it. The common coverage is their product. Keep
                    // the uncovered text and restore the difference
                    // with the combined, premultiplied strip paint.
                    // Taper to ordinary knockout at a partially shared
                    // edge so a trace of one pass cannot light the pixel.
                    let [common, low, high] = joint.get(i).copied().unwrap_or_default();
                    let restore = if high > 0. { (low / high) * a * (s[3] - common).max(0.) / s[3] } else { 0. };
                    for c in 0..4 {
                        p[c] = p[c] * (1. - s[3]) + s[c] * (1. - a + restore);
                    }
                }
                painted
            },
        )
        .reduce(|| false, |a, b| a | b);
    painted.then(|| Arc::new(LayerRaster { x, y, img, blend: Blend::Normal, encoded_over: text[0].encoded_over }))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn raster(x: i32, px: &[f32]) -> Arc<LayerRaster> {
        let mut img = super::super::Image::new(px.len() / 4, 1);
        img.px.copy_from_slice(px);
        Arc::new(LayerRaster { x, y: 0, img, blend: Blend::Normal, encoded_over: false })
    }
    #[test]
    fn duplicate_bands_do_not_stack_alpha_or_paint_over_letters() {
        let text = raster(1, &[1., 1., 1., 1., 1., 1., 1., 1.]);
        let band = raster(0, &[0.5, 0., 0., 0.5, 1., 0., 0., 1., 0.5, 0., 0., 0.5]);
        let out = knockout(&[text], &[(7, band.clone()), (7, band.clone())], &[(7, band)], 3, 1).unwrap();
        assert_eq!(&out.img.px[..], &[0.5, 0., 0., 0.5, 0., 0., 0., 0., 0.5, 0.5, 0.5, 0.5]);
    }
    #[test]
    fn independent_paint_passes_compound_even_if_swatch_is_shared() {
        let text = raster(1, &[1.; 4]);
        let red = raster(0, &[0.5, 0., 0., 0.5]);
        let blue = raster(0, &[0., 0., 0.5, 0.5]);
        let passes = [(3, red.clone()), (2, red.clone()), (2, red), (1, blue)];
        let out = knockout(&[text], &passes, &[], 2, 1).unwrap();
        assert_eq!(&out.img.px[..4], &[0.375, 0., 0.5, 0.875]);
    }
    #[test]
    fn coincident_half_coverage_knocks_out_each_pass_independently() {
        let text = raster(0, &[1., 1., 1., 1.]);
        let strip = raster(0, &[0.5, 0., 0., 0.5]);
        let paints = [(1, strip.clone()), (2, strip.clone()), (3, strip)];
        let out = knockout(&[text], &paints, &[], 1, 1).unwrap();
        assert_eq!(out.img.px, [0.875, 0.125, 0.125, 0.875]);
    }
    #[test]
    fn shared_edge_is_continuous_as_one_strip_enters() {
        let pixel = |alpha| {
            let text = raster(0, &[1.; 4]);
            let strip = raster(0, &[0.5, 0., 0., 0.5]);
            let paints = [(1, strip.clone()), (2, strip), (3, raster(0, &[alpha, 0., 0., alpha]))];
            knockout(&[text], &paints, &[], 1, 1).unwrap().img.px[3]
        };
        assert!((pixel(0.0001) - pixel(0.)).abs() < 0.001);
        assert!(pixel(0.25) > pixel(0.) && pixel(0.25) < pixel(0.5));
    }
    #[test]
    fn extension_requires_a_matching_active_pass_and_clips_to_view() {
        let text = raster(2, &[1.; 4]);
        let band = raster(1, &[0.5, 0., 0., 0.5]);
        let left = raster(-1, &[1., 0., 0., 1., 1., 0., 0., 1.]);
        let unrelated = raster(2, &[0., 1., 0., 1.]);
        let out = knockout(&[text], &[(7, band)], &[(7, left), (8, unrelated)], 3, 1).unwrap();
        assert_eq!(&out.img.px[..], &[1., 0., 0., 1., 0.5, 0., 0., 0.5, 1., 1., 1., 1.]);
    }
}
