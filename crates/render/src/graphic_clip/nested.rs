//! Partial imports keep paint order and an outermost-first path per raster.
//! A precomposition fades its combined image, including child overlap.
use super::{Arc, Blend, LayerRaster, compose_tight};
use rayon::prelude::*;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock, Weak};

type Raster = Arc<LayerRaster>;
type Input = (Vec<(u64, f64)>, Raster);
const MAX_DEPTH: usize = 8;

pub(super) fn compose(mut layers: Vec<Input>, w: usize, h: usize) -> Vec<Raster> {
    for (path, _) in &mut layers {
        if path.len() > MAX_DEPTH || path.iter().any(|(_, alpha)| !(0.0..=1.).contains(alpha)) {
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
        let Some(&(_, alpha)) = run[0].0.get(depth) else {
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
        if alpha == 1. && children.iter().all(|r| r.blend == Blend::Normal && r.encoded_over == first.encoded_over) {
            out.extend(children);
        } else if let Some(raster) = isolate(&children, alpha as f32, size) {
            out.push(raster);
        }
    }
    out
}

// Weak input identities prevent address reuse without retaining source images.
// A parent can safely reuse an output across instances with identical pixels.
struct Entry {
    inputs: Vec<Weak<LayerRaster>>,
    size: (usize, usize),
    alpha: f32,
    raster: Raster,
    bytes: usize,
}

impl Entry {
    fn matches(&self, children: &[Raster], alpha: f32, size: (usize, usize)) -> bool {
        self.size == size
            && self.alpha == alpha
            && self.inputs.len() == children.len()
            && self.inputs.iter().zip(children).all(|(weak, child)| std::ptr::eq(weak.as_ptr(), Arc::as_ptr(child)))
    }
}

fn isolate(children: &[Raster], alpha: f32, size: (usize, usize)) -> Option<Raster> {
    const MAX_BYTES: usize = 160 << 20;
    static CACHE: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let lock = || cache.lock().unwrap_or_else(|e| e.into_inner());
    let matches = |e: &Entry| e.matches(children, alpha, size);
    {
        let mut entries = lock();
        if let Some(i) = entries.iter().position(matches) {
            let entry = entries.remove(i)?;
            let hit = entry.raster.clone();
            entries.push_front(entry);
            return Some(hit);
        }
    }

    let (mut img, x, y) = compose_tight(children, size.0, size.1)?;
    if alpha != 1. {
        // Premultiplied RGB and coverage must receive the same factor.
        img.px.par_chunks_mut(16384).for_each(|chunk| chunk.iter_mut().for_each(|c| *c *= alpha));
    }
    let bytes = img.px.capacity().saturating_mul(size_of::<f32>());
    let encoded_over = children.iter().all(|r| r.encoded_over);
    let raster = Arc::new(LayerRaster { x, y, img, blend: Blend::Normal, encoded_over });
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
        entries.push_front(Entry { inputs: children.iter().map(Arc::downgrade).collect(), size, alpha, raster: raster.clone(), bytes });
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
    fn group_fade_happens_after_overlap_and_nested_fades() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let blue = pixel([0., 0., 1., 1.], Blend::Normal);
        let path = vec![(1, 0.5), (2, 0.25)];
        let out = compose(vec![(path.clone(), red), (path, blue)], 4, 4);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].x, out[0].y), (2, 3));
        assert_eq!(out[0].img.px, [0., 0., 0.125, 0.125]);
    }

    #[test]
    fn separate_instances_and_intervening_layers_keep_paint_order() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let blue = pixel([0., 0., 1., 1.], Blend::Normal);
        let out = compose(vec![(vec![(1, 0.5)], red.clone()), (vec![(2, 0.5)], blue), (vec![(1, 0.5)], red)], 4, 4);
        assert_eq!(out.len(), 3);
        assert_eq!(compose_tight(&out, 4, 4).unwrap().0.px, [0.625, 0., 0.25, 0.875]);
    }

    #[test]
    fn identity_passes_through_only_associative_layers() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        let multiply = pixel([0., 0., 1., 1.], Blend::Multiply);
        let out = compose(vec![(vec![(1, 1.)], red.clone()), (vec![(1, 1.)], red.clone()), (vec![(2, 1.)], multiply)], 4, 4);
        assert_eq!(out.len(), 3);
        assert!(Arc::ptr_eq(&out[0], &red) && Arc::ptr_eq(&out[1], &red));
        assert_eq!(out[2].blend, Blend::Normal);
        assert_eq!(compose_tight(&out, 4, 4).unwrap().0.px, [0., 0., 1., 1.]);
    }

    #[test]
    fn malformed_paths_do_not_poison_adjacent_instances_or_cache() {
        let red = pixel([1., 0., 0., 1.], Blend::Normal);
        for path in [vec![(1, f64::NAN)], vec![(1, 1.01)], vec![(1, 0.5); 9]] {
            let input = vec![(path, red.clone()), (vec![(1, 0.)], red.clone()), (vec![(1, 0.25)], red.clone())];
            let out = compose(input, 4, 4);
            assert_eq!(out.len(), 2);
            assert!(Arc::ptr_eq(&out[0], &red));
            assert_eq!(out[1].img.px, [0.25, 0., 0., 0.25]);
        }
        assert!(compose(vec![(vec![(1, 0.25)], red)], 1, 1).is_empty());
    }
}
