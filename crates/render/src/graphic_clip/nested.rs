//! Partial imports keep paint order and an outermost-first path per raster.
//! A precomposition fades its combined image, including child overlap.
use super::{Arc, Blend, LayerRaster, Xform, compose_tight, native_mask};
use rayon::prelude::*;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock, Weak};
mod blur;
pub(super) use blur::Blur;

type Raster = Arc<LayerRaster>;
#[derive(Clone, PartialEq)]
pub(super) struct Clip {
    pub(super) masks: Vec<native_mask::Sample>,
    pub(super) matrix: Xform,
    pub(super) blur: Option<Blur>,
}

type Group = (u64, f64, Option<Clip>);
pub(super) type Input = (Vec<Group>, Raster);
const MAX_DEPTH: usize = 8;

// Backdrop-dependent passes have already inherited group opacity. Clip
// their premultiplied ink in place before blending with the backdrop.
pub(super) fn clip_leaf(mut raster: Raster, path: &[Group]) -> Option<Raster> {
    if path.len() > MAX_DEPTH {
        return None;
    }
    for clip in path.iter().rev().filter_map(|(_, _, c)| c.as_ref()) {
        raster = isolate(std::slice::from_ref(&raster), 1., None, Some(clip))?;
    }
    Some(raster)
}

pub(super) fn compose(mut layers: Vec<Input>, w: usize, h: usize) -> Vec<Raster> {
    for (path, _) in &mut layers {
        if path.len() > MAX_DEPTH || path.iter().any(|(_, alpha, _)| !(0.0..=1.).contains(alpha)) {
            path.clear();
        }
    }
    if layers.iter().all(|(path, _)| path.is_empty()) {
        return layers.into_iter().map(|(_, raster)| raster).collect();
    }
    stack(&layers, 0, (w, h))
}

fn stack(layers: &[Input], depth: usize, size: (usize, usize)) -> Vec<Raster> {
    let mut out = Vec::with_capacity(layers.len());
    // An unrelated layer ends a run even if the same source occurs later.
    // A differing sampled fade also starts a new instance.
    for run in layers.chunk_by(|a, b| a.0.get(depth) == b.0.get(depth)) {
        let Some(&(_, alpha, ref clip)) = run[0].0.get(depth) else {
            out.extend(run.iter().map(|(_, r)| Arc::clone(r)));
            continue;
        };
        if alpha == 0. {
            continue;
        }
        let children = stack(run, depth + 1, size);
        let Some(first) = children.first() else { continue };
        // Normal source-over is associative in one transfer space. Preserve
        // raster identities and the existing dirty-region frame cache here.
        if clip.is_none() && alpha == 1. && children.iter().all(|r| r.blend == Blend::Normal && r.encoded_over == first.encoded_over) {
            out.extend(children);
        } else if let Some(raster) = isolate(&children, alpha as f32, Some(size), clip.as_ref()) {
            out.push(raster);
        }
    }
    out
}

// Weak input identities prevent address reuse without retaining source images.
// A parent can safely reuse an output across instances with identical pixels.
struct Entry {
    inputs: Vec<Weak<LayerRaster>>,
    size: Option<(usize, usize)>,
    clip: Option<Clip>,
    alpha: f32,
    raster: Raster,
    bytes: usize,
}

impl Entry {
    fn matches(&self, children: &[Raster], alpha: f32, size: Option<(usize, usize)>, clip: Option<&Clip>) -> bool {
        self.size == size
            && self.alpha == alpha
            && self.inputs.len() == children.len()
            && self.inputs.iter().zip(children).all(|(weak, child)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(child)))
            && self.clip.as_ref() == clip
    }
}

fn isolate(children: &[Raster], alpha: f32, size: Option<(usize, usize)>, clip: Option<&Clip>) -> Option<Raster> {
    const MAX_BYTES: usize = 160 << 20;
    static CACHE: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    let matches = |e: &Entry| e.matches(children, alpha, size, clip);
    {
        let mut entries = lock();
        if let Some(i) = entries.iter().position(matches) {
            let entry = entries.remove(i)?;
            let hit = entry.raster.clone();
            entries.push_front(entry);
            return Some(hit);
        }
    }

    let (mut img, mut x, mut y, blend, encoded_over) = if let Some((w, h)) = size {
        let (img, x, y) = compose_tight(children, w, h)?;
        (img, x, y, Blend::Normal, children.iter().all(|r| r.encoded_over))
    } else {
        let [r] = children else { return None };
        (r.img.clone(), r.x, r.y, r.blend, r.encoded_over)
    };
    if let Some(clip) = clip {
        if !clip.matrix.iter().all(|x| x.is_finite()) {
            return None;
        }
        if !clip.masks.is_empty() {
            let mask = native_mask::coverage(&clip.masks, &clip.matrix, (x, y), img.w, img.h)?;
            native_mask::finish(&mut img.px, &mask, None);
        }
        if let Some(blur) = clip.blur
            && let Some(result) = blur.apply(&img, x, y)
        {
            (img, x, y) = result;
        }
    }
    if alpha != 1. {
        // Premultiplied RGB and coverage must receive the same factor.
        img.px.par_chunks_mut(16384).for_each(|chunk| chunk.iter_mut().for_each(|c| *c *= alpha));
    }
    let clip_bytes = clip.map_or(0, |c| c.masks.iter().map(native_mask::Sample::storage_bytes).sum::<usize>());
    let bytes = img.px.capacity().saturating_mul(size_of::<f32>()).saturating_add(clip_bytes);
    let raster = Arc::new(LayerRaster { x, y, img, blend, encoded_over });
    if bytes <= MAX_BYTES && children.len() <= 128 {
        let mut entries = lock();
        if let Some(hit) = entries.iter().find(|e| matches(e)) {
            return Some(hit.raster.clone());
        }
        entries.retain(|entry| entry.inputs.iter().all(|source| source.strong_count() > 0));
        let mut used: usize = entries.iter().map(|e| e.bytes).sum();
        while entries.len() >= 48 || used + bytes > MAX_BYTES {
            let Some(old) = entries.pop_back() else { break };
            used -= old.bytes;
        }
        entries.push_front(Entry { inputs: children.iter().map(Arc::downgrade).collect(), size, alpha, clip: clip.cloned(), raster: raster.clone(), bytes });
    }
    Some(raster)
}

#[cfg(test)]
mod tests {
    use super::{Arc, Blend, LayerRaster, Raster, compose, compose_tight};
    use crate::Image;

    fn pixel(color: [f32; 4], blend: Blend) -> Raster {
        Arc::new(LayerRaster { x: 2, y: 3, img: Image::filled(1, 1, color), blend, encoded_over: false })
    }

    #[test]
    fn parent_mask_uses_output_coordinates_after_overlap_and_invalidates_cache() {
        let json = r#"[{"mode":"add","keys":[{"tick":0,"opacity":0.5,"vertices":[[-1,-1,0,0,0,0],[2,-1,0,0,0,0],[2,2,0,0,0,0],[-1,2,0,0,0,0]]}]}]"#;
        let clip = super::Clip { masks: super::native_mask::group(json, filmcraft_time::Tick::ZERO).unwrap(), matrix: [1., 0., 0., 1., 2., 3.], blur: None };
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let blue = pixel([0., 0., 1., 1.], Blend::Normal);
        let render = |clip| {
            let path = vec![(5, 0.5, Some(clip))];
            compose(vec![(path.clone(), red.clone()), (path, blue.clone())], 4, 4).remove(0)
        };
        let a = render(clip.clone());
        assert_eq!(a.img.px, [0., 0., 0.25, 0.25]);
        let mut moved = clip.clone();
        moved.matrix[4] = 8.;
        assert_eq!(render(moved).img.px, [0.; 4]);
        let mut faded = clip.clone();
        faded.masks[0].opacity = 0.25;
        assert_eq!(render(faded).img.px, [0., 0., 0.125, 0.125]);
        let mut leaf = pixel([1., 0., 0., 1.], Blend::Multiply);
        Arc::get_mut(&mut leaf).unwrap().encoded_over = true;
        let passthrough = super::clip_leaf(leaf, &[(1, 0.4, Some(clip))]).unwrap();
        assert_eq!(passthrough.img.px, [0.5, 0., 0., 0.5]);
        assert!(passthrough.encoded_over && passthrough.blend == Blend::Multiply);
    }

    #[test]
    fn blur_only_group_has_separate_cache_identity_and_padded_origin() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let render = |radius| {
            let clip = super::Clip { masks: vec![], matrix: filmcraft_text::raster::IDENTITY, blur: super::Blur::new(radius, 0., 1, None) };
            compose(vec![(vec![(1, 0.5, Some(clip))], red.clone())], 6, 6).remove(0)
        };
        let a = render(0.5);
        assert_eq!((a.x, a.y, a.img.w), (1, 3, 3));
        assert_eq!(a.img.get(1, 0), [0.25, 0., 0., 0.25]);
        let b = render(1.);
        assert_eq!(b.img.get(1, 0), [1. / 6., 0., 0., 1. / 6.]);
    }

    #[test]
    fn group_fade_happens_after_overlap_and_nested_fades() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let blue = pixel([0., 0., 1., 1.], Blend::Normal);
        let path = vec![(1, 0.5, None), (2, 0.25, None)];
        let out = compose(vec![(path.clone(), red), (path, blue)], 4, 4);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].x, out[0].y), (2, 3));
        assert_eq!(out[0].img.px, [0., 0., 0.125, 0.125]);
    }

    #[test]
    fn separate_instances_and_intervening_layers_keep_paint_order() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let blue = pixel([0., 0., 1., 1.], Blend::Normal);
        let out = compose(vec![(vec![(1, 0.5, None)], red.clone()), (vec![(2, 0.5, None)], blue), (vec![(1, 0.5, None)], red)], 4, 4);
        assert_eq!(out.len(), 3);
        assert_eq!(compose_tight(&out, 4, 4).unwrap().0.px, [0.625, 0., 0.25, 0.875]);
    }

    #[test]
    fn identity_passes_through_only_associative_layers() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let multiply = pixel([0., 0., 1., 1.], Blend::Multiply);
        let out = compose(vec![(vec![(1, 1., None)], red.clone()), (vec![(1, 1., None)], red.clone()), (vec![(2, 1., None)], multiply)], 4, 4);
        assert_eq!(out.len(), 3);
        assert!(Arc::ptr_eq(&out[0], &red) && Arc::ptr_eq(&out[1], &red));
        assert_eq!(out[2].blend, Blend::Normal);
        assert_eq!(compose_tight(&out, 4, 4).unwrap().0.px, [0., 0., 1., 1.]);
    }

    #[test]
    fn malformed_paths_do_not_poison_adjacent_instances_or_cache() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        for path in [vec![(1, f64::NAN, None)], vec![(1, 1.01, None)], vec![(1, 0.5, None); 9]] {
            let input = vec![(path, red.clone()), (vec![(1, 0., None)], red.clone()), (vec![(1, 0.25, None)], red.clone())];
            let out = compose(input, 4, 4);
            assert_eq!(out.len(), 2);
            assert!(Arc::ptr_eq(&out[0], &red));
            assert_eq!(out[1].img.px, [0.25, 0., 0., 0.25]);
        }
        assert!(compose(vec![(vec![(1, 0.25, None)], red)], 1, 1).is_empty());
    }
}
