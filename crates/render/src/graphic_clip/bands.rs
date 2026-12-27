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
            refit |= text.text != *original;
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
    let extent = if refit { (span + 1.5 * side).max(width * 0.5) } else { span + 2. * side };
    Some(Layout { size: ((width + 2. * side) as f32, extent as f32), refit })
}

// The recovered color passes describe one moving matte. Use the strongest
// coverage at each pixel, so overlapping duplicates cannot compound a fade.
pub(super) fn knockout(text: &[Arc<LayerRaster>], bands: &[Arc<LayerRaster>], w: usize, h: usize) -> Option<Arc<LayerRaster>> {
    if bands.is_empty() || text.is_empty() || text.iter().any(|r| r.blend != Blend::Normal) {
        return None;
    }
    let encoded_over = text[0].encoded_over;
    let all: Vec<_> = text.iter().chain(bands).cloned().collect();
    let [x, y, right, bottom] = super::tight_bounds(&all, w, h)?;
    if (right - x) as usize > (16 << 20) / (bottom - y) as usize {
        return None;
    }
    let mut img = super::Image::new((right - x) as usize, (bottom - y) as usize);
    super::compose_rows(&mut img, text, -x, -y, [0, 0, right - x, bottom - y]);
    let mut mask = vec![[0_f32; 4]; img.w * img.h];
    for band in bands {
        for row in 0..band.img.h {
            let dy = band.y + row as i32 - y;
            if dy < 0 || dy >= img.h as i32 {
                continue;
            }
            for col in 0..band.img.w {
                let dx = band.x + col as i32 - x;
                if dx < 0 || dx >= img.w as i32 {
                    continue;
                }
                let i = dy as usize * img.w + dx as usize;
                let p = band.img.px.as_chunks::<4>().0[row * band.img.w + col];
                if p[3] >= mask[i][3] {
                    mask[i] = p;
                }
            }
        }
    }
    if !mask.iter().any(|p| p[3] > 0.) {
        return None;
    }
    for (p, s) in img.px.as_chunks_mut::<4>().0.iter_mut().zip(mask) {
        let a = p[3];
        for c in 0..4 {
            p[c] = p[c] * (1. - s[3]) + s[c] * (1. - a);
        }
    }
    Some(Arc::new(LayerRaster { x, y, img, blend: Blend::Normal, encoded_over }))
}

#[test]
fn duplicate_bands_do_not_stack_alpha_or_paint_over_letters() {
    let raster = |x, px: &[f32]| {
        let mut img = super::Image::new(px.len() / 4, 1);
        img.px.copy_from_slice(px);
        Arc::new(LayerRaster { x, y: 0, img, blend: Blend::Normal, encoded_over: false })
    };
    let text = raster(1, &[1., 1., 1., 1., 1., 1., 1., 1.]);
    let band = raster(0, &[0.5, 0., 0., 0.5, 1., 0., 0., 1., 0.5, 0., 0., 0.5]);
    let out = knockout(&[text], &[band.clone(), band], 3, 1).unwrap();
    assert_eq!(&out.img.px[..], &[0.5, 0., 0., 0.5, 0., 0., 0., 0., 0.5, 0.5, 0.5, 0.5]);
}
