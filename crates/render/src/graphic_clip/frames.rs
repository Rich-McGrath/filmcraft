//! Share the exact finished RGBA frame between GPU plans for unchanged layers.
//! Weak identities keep evicted source buffers out of the cache. A changed
//! transform, face, animated property or layer order produces a different key.
use super::{Arc, LayerRaster, compose_rows, compose_tight, tight_bounds};
use crate::Image;
use filmcraft_frame::VideoFrame;
use rayon::prelude::*;
use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock, Weak};

type Output = (Arc<VideoFrame>, i32, i32);
struct Entry {
    size: (usize, usize),
    layers: Vec<(Weak<LayerRaster>, [i32; 4])>,
    output: Output,
    bytes: usize,
}

impl Entry {
    fn matches(&self, layers: &[Arc<LayerRaster>], size: (usize, usize)) -> bool {
        self.size == size && self.layers.len() == layers.len() && self.layers.iter().zip(layers).all(|((a, _), b)| std::ptr::eq(a.as_ptr(), Arc::as_ptr(b)))
    }

    // Raster effects (including glow and blur) are baked before compositing.
    // Each blend reads only the destination pixel, so a change cannot affect
    // anything outside the union of its previous and current raster bounds.
    fn reuse(&self, layers: &[Arc<LayerRaster>], size: (usize, usize), [x, y, right, bottom]: [i32; 4]) -> Option<Reuse> {
        let (frame, ox, oy) = &self.output;
        let (w, h) = (right - x, bottom - y);
        if self.size != size || self.layers.len() != layers.len() || (*ox, *oy, frame.width as i32, frame.height as i32) != (x, y, w, h) {
            return None;
        }
        let mut dirty = [right, bottom, x, y];
        for ((old, bounds), new) in self.layers.iter().zip(layers) {
            if !std::ptr::eq(old.as_ptr(), Arc::as_ptr(new)) {
                for [l, t, r, b] in [*bounds, extent(new)] {
                    dirty = [dirty[0].min(l), dirty[1].min(t), dirty[2].max(r), dirty[3].max(b)];
                }
            }
        }
        let [l, t, r, b] = dirty;
        let (l, t, r, b) = (l.max(x) - x, t.max(y) - y, r.min(right) - x, b.min(bottom) - y);
        // For widespread changes a fresh transparent buffer is cheaper.
        if r <= l || b <= t || i64::from(r - l) * i64::from(b - t) > i64::from(w) * i64::from(h) / 2 {
            return None;
        }
        let filmcraft_frame::PixelData::RgbaF32(px) = &frame.data else { return None };
        Some(Reuse { pixels: px.clone(), dirty: [l, t, r, b] })
    }
}

fn extent(r: &LayerRaster) -> [i32; 4] {
    [r.x, r.y, r.x + r.img.w as i32, r.y + r.img.h as i32]
}

struct Reuse {
    pixels: Arc<Vec<f32>>,
    dirty: [i32; 4],
}

impl Reuse {
    fn compose(&self, layers: &[Arc<LayerRaster>], [x, y, right, bottom]: [i32; 4], base: Option<&[f32]>) -> (Image, i32, i32) {
        let [l, t, r, b] = self.dirty;
        let mut img = Image::new((right - x) as usize, (bottom - y) as usize);
        if img.px.is_empty() {
            return (img, x, y);
        }
        let stride = 4 * img.w;
        img.px.par_chunks_mut(stride).zip(self.pixels.par_chunks(stride)).enumerate().for_each(|(row, (dst, src))| {
            if (t..b).contains(&(row as i32)) {
                dst[..4 * l as usize].copy_from_slice(&src[..4 * l as usize]);
                dst[4 * r as usize..].copy_from_slice(&src[4 * r as usize..]);
                if let Some(base) = base {
                    let range = 4 * l as usize..4 * r as usize;
                    let offset = row * stride;
                    dst[range.clone()].copy_from_slice(&base[offset + range.start..offset + range.end]);
                }
            } else {
                dst.copy_from_slice(src);
            }
        });
        compose_rows(&mut img, layers, -x, -y, self.dirty);
        (img, x, y)
    }
}

// Cache only a proven stationary prefix, keeping layer order and float
// precision intact. Weak identities prevent recycling keys after eviction.
struct Backdrop {
    layers: Vec<Weak<LayerRaster>>,
    bounds: [i32; 4],
    pixels: OnceLock<Option<Vec<f32>>>,
}

fn backdrop(layers: &[Arc<LayerRaster>], count: usize, bounds: [i32; 4], reuse: Option<&Reuse>) -> Option<(Image, i32, i32)> {
    static LAST: OnceLock<Mutex<Option<Arc<Backdrop>>>> = OnceLock::new();
    let [x, y, right, bottom] = bounds;
    let (w, h) = ((right - x) as usize, (bottom - y) as usize);
    if layers.len() < 3 || w * h > 1920 * 1080 || w * h < 256 * 256 {
        return None;
    }
    let cache = LAST.get_or_init(Default::default);
    let job = {
        let mut slot = cache.lock().unwrap_or_else(|e| e.into_inner());
        // A cached prefix can survive a different preview being the most
        // recent frame, or more foreground layers settling momentarily.
        if let Some(b) = slot.as_ref().filter(|b| {
            b.bounds == bounds && b.layers.len() <= layers.len() && b.layers.iter().zip(layers).all(|(old, r)| std::ptr::eq(old.as_ptr(), Arc::as_ptr(r)))
        }) {
            b.clone()
        } else {
            if !(3..=128).contains(&count) || count >= layers.len() {
                return None;
            }
            // Avoid painting an entire new backdrop just for a small edit.
            if let Some(Reuse { dirty: [l, t, r, b], .. }) = reuse
                && (r - l) as usize * ((b - t) as usize) < w * h / 8
            {
                return None;
            }
            let b = Arc::new(Backdrop { layers: layers[..count].iter().map(Arc::downgrade).collect(), bounds, pixels: OnceLock::new() });
            *slot = Some(b.clone());
            b
        }
    };
    let count = job.layers.len();
    let region = [0, 0, w as i32, h as i32];
    // A Rayon worker must not wait for another render that needs its pool.
    if job.pixels.get().is_none() && rayon::current_thread_index().is_some() {
        return None;
    }
    let pixels = job
        .pixels
        .get_or_init(|| {
            let mut img = Image::new(w, h);
            if img.px.is_empty() {
                return None;
            }
            compose_rows(&mut img, &layers[..count], -x, -y, region);
            Some(img.px)
        })
        .as_ref()?;
    if let Some(previous) = reuse {
        return Some(previous.compose(&layers[count..], bounds, Some(pixels)));
    }
    let mut img = Image { w, h, px: pixels.clone() };
    compose_rows(&mut img, &layers[count..], -x, -y, region);
    Some((img, x, y))
}

const MAX_BYTES: usize = 192 << 20;
const MAX_ENTRIES: usize = 48;

pub(super) fn frame(layers: &[Arc<LayerRaster>], w: usize, h: usize) -> Option<Output> {
    if layers.is_empty() {
        return None;
    }
    static CACHE: OnceLock<Mutex<VecDeque<Entry>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let size = (w, h);
    let bounds = tight_bounds(layers, w, h)?;
    let (reuse, prefix) = {
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = entries.iter().position(|entry| entry.matches(layers, size)) {
            let hit = entries.remove(i)?;
            let out = hit.output.clone();
            entries.push_front(hit);
            return Some(out);
        }
        let prefix = entries
            .iter()
            .find(|e| e.size == size)
            .map_or(0, |e| e.layers.iter().zip(layers).take_while(|((a, _), b)| std::ptr::eq(a.as_ptr(), Arc::as_ptr(b))).count());
        (entries.iter().find_map(|e| e.reuse(layers, size, bounds)), prefix)
    };
    let (img, x, y) = backdrop(layers, prefix, bounds, reuse.as_ref())
        .or_else(|| reuse.map(|previous| previous.compose(layers, bounds, None)))
        .or_else(|| compose_tight(layers, w, h))?;
    let bytes = img.px.capacity().saturating_mul(size_of::<f32>());
    let output = (Arc::new(VideoFrame::rgba_f32(img.w as u32, img.h as u32, img.px)), x, y);
    if bytes <= MAX_BYTES && layers.len() <= 128 {
        let mut entries = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(e) = entries.iter().find(|e| e.matches(layers, size)) {
            return Some(e.output.clone());
        }
        entries.retain(|e| e.layers.iter().all(|(l, _)| l.strong_count() > 0));
        let mut used = entries.iter().map(|e| e.bytes).sum::<usize>();
        while entries.len() >= MAX_ENTRIES || used + bytes > MAX_BYTES {
            let Some(old) = entries.pop_back() else { break };
            used -= old.bytes;
        }
        entries.push_front(Entry { size, layers: layers.iter().map(|r| (Arc::downgrade(r), extent(r))).collect(), output: output.clone(), bytes });
    }
    Some(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use filmcraft_frame::PixelData;
    #[test]
    fn cached_backdrop_preserves_blends_and_rejects_changed_layers() {
        use crate::blend::Blend;
        let make = |x, blend| Arc::new(LayerRaster { x, y: 0, blend, encoded_over: true, img: Image::filled(256, 256, [0.24, 0.17, 0.11, 0.55]) });
        let mut layers = [make(0, Blend::Normal), make(4, Blend::Multiply), make(8, Blend::Screen), make(30, Blend::Normal)];
        for i in [3, 3, 1] {
            layers[i] = make(-3, Blend::Multiply);
            let cached = backdrop(&layers, 3, [0, 0, 256, 256], None).unwrap();
            let reference = compose_tight(&layers, 256, 256).unwrap();
            assert!(cached.0.px == reference.0.px);
        }
    }
    #[test]
    fn dirty_foreground_restarts_from_stationary_blended_pixels() {
        use crate::blend::Blend;
        let make = |x, y, w, h, blend| Arc::new(LayerRaster { x, y, blend, encoded_over: true, img: Image::filled(w, h, [0.24, 0.17, 0.11, 0.55]) });
        let mut layers = [
            make(4, 5, 256, 256, Blend::Normal),
            make(4, 5, 256, 256, Blend::Multiply),
            make(4, 5, 256, 256, Blend::Screen),
            make(30, 25, 120, 100, Blend::Normal),
        ];
        let bounds = [4, 5, 260, 261];
        let old = compose_tight(&layers, 260, 261).unwrap().0;
        layers[3] = make(50, 45, 120, 100, Blend::Multiply);
        let previous = Reuse { pixels: Arc::new(old.px), dirty: [26, 20, 166, 140] };
        let new = backdrop(&layers, 3, bounds, Some(&previous)).unwrap();
        assert!(new.0 == compose_tight(&layers, 260, 261).unwrap().0);
    }

    #[test]
    fn dirty_region_matches_full_composition_after_motion_and_eviction() {
        use crate::blend::Blend;
        let make = |x, y, w, h, color, blend| Arc::new(LayerRaster { x, y, blend, encoded_over: true, img: Image::filled(w, h, color) });
        let bg = make(2, 3, 24, 15, [0.1, 0.3, 0.6, 0.8], Blend::Normal);
        let top = make(3, 4, 20, 13, [0.3, 0.2, 0.1, 0.5], Blend::Multiply);
        let first = [bg.clone(), make(2, 6, 4, 3, [0.7, 0.1, 0., 0.8], Blend::Screen), top.clone()];
        let size = (22, 17);
        let entry =
            Entry { size, layers: first.iter().map(|r| (Arc::downgrade(r), extent(r))).collect(), output: frame(&first, size.0, size.1).unwrap(), bytes: 0 };
        drop(first);
        let mut next = [bg, make(11, 8, 6, 4, [0.2, 0., 0.1, 0.3], Blend::Normal), top];
        let bounds = tight_bounds(&next, size.0, size.1).unwrap();
        let [x, y, right, bottom] = bounds;
        let mut original = Image::new((right - x) as usize, (bottom - y) as usize);
        for layer in &next {
            super::super::composite_raster(&mut original, layer, -x, -y);
        }
        assert_eq!(compose_tight(&next, size.0, size.1).unwrap().0, original);
        let reuse = entry.reuse(&next, size, bounds).unwrap();
        assert_eq!(reuse.dirty, [0, 3, 15, 9]);
        assert_eq!(reuse.compose(&next, bounds, None), compose_tight(&next, size.0, size.1).unwrap());
        next.swap(0, 2);
        assert!(entry.reuse(&next, size, bounds).is_none());
    }

    #[test]
    fn overlay_preserves_transparent_and_partial_shape_edges() {
        let mut img = Image::filled(2, 1, [0., 0., 0.5, 0.5]);
        img.px[4..].fill(0.);
        super::super::Overlay { mode: crate::blend::Blend::Normal, color: [1., 0., 0., 1.] }.apply(&mut img);
        assert_eq!(img.get(0, 0), [0.5, 0., 0., 0.5]);
        assert_eq!(img.get(1, 0), [0.; 4]);
    }
    #[test]
    fn imported_shape_opacity_matches_original_sdr_ramp() {
        let mut d = Image::filled(2, 1, [0., 0., 0., 1.]);
        let mut layer = LayerRaster { x: 0, y: 0, blend: crate::blend::Blend::Normal, encoded_over: true, img: Image::filled(2, 1, [0.5; 4]) };
        let half = filmcraft_color::srgb_to_linear(0.5) * 0.5;
        layer.img.px[4..7].fill(half);
        super::super::composite_raster(&mut d, &layer, 0, 0);
        for (i, code) in [(0, 128.), (1, 64.)] {
            assert!((filmcraft_color::linear_to_srgb(d.get(i, 0)[0]) * 255. - code).abs() < 0.51);
        }
        let mut clear = Image::new(2, 1);
        super::super::composite_raster(&mut clear, &layer, 0, 0);
        assert_eq!(clear.px, layer.img.px);
    }
    #[test]
    fn sdr_text_over_translucent_plate_preserves_coverage_and_pass_order() {
        let mut layer = LayerRaster { x: 0, y: 0, blend: crate::blend::Blend::Normal, encoded_over: true, img: Image::filled(1, 1, [0.5, 0., 0., 0.5]) };
        let mut dst = Image::filled(1, 1, [0., 0., 0.5, 0.5]);
        super::super::composite_raster(&mut dst, &layer, 0, 0);
        // Straight encoded channels contribute in the ratio 2:1, with
        // combined coverage 3/4. The framebuffer holds premultiplied linear RGB.
        let [r, g, b, a] = dst.get(0, 0);
        assert_eq!((g, a), (0., 0.75));
        assert!((r - a * filmcraft_color::srgb_to_linear(2. / 3.)).abs() < 1e-6);
        assert!((b - a * filmcraft_color::srgb_to_linear(1. / 3.)).abs() < 1e-6);
        layer.encoded_over = false;
        let mut linear = Image::filled(1, 1, [0., 0., 0.5, 0.5]);
        super::super::composite_raster(&mut linear, &layer, 0, 0);
        assert_eq!(linear.get(0, 0), [0.5, 0., 0.25, 0.75]);
    }
    #[test]
    fn artistic_raster_matches_compositor_at_clipped_edges() {
        for blend in [
            crate::blend::Blend::Screen,
            crate::blend::Blend::Overlay,
            crate::blend::Blend::LinearDodge,
            crate::blend::Blend::Difference,
            crate::blend::Blend::Multiply,
        ] {
            let mut actual = Image::filled(2, 1, [0.15, 0.25, 0.05, 0.5]);
            let mut expected = actual.clone();
            let color = [0.25, 0.0, 0.3, 0.5];
            let layer = LayerRaster { encoded_over: false, x: -1, y: 0, blend, img: Image::filled(3, 1, color) };
            super::super::composite_raster(&mut actual, &layer, 0, 0);
            crate::blend::composite(&mut expected, &Image::filled(2, 1, color), 1., blend);
            assert_eq!(actual.px, expected.px);
        }
    }

    #[test]
    fn shared_frame_tracks_order_clipping_and_replacement() {
        let make = |color: [f32; 4]| {
            Arc::new(LayerRaster { encoded_over: false, blend: crate::blend::Blend::Normal, x: 1, y: 1, img: Image { w: 2, h: 1, px: color.repeat(2) } })
        };
        let red = make([1., 0., 0., 1.]);
        let blue = make([0., 0., 0.5, 0.5]);
        let layers = [red.clone(), blue.clone()];
        let (a, x, y) = frame(&layers, 4, 4).unwrap();
        assert_eq!((x, y), (1, 1));
        assert!(Arc::ptr_eq(&a, &frame(&layers, 4, 4).unwrap().0));
        let PixelData::RgbaF32(px) = &a.data else { panic!("expected linear RGBA") };
        assert_eq!(px.as_slice(), compose_tight(&layers, 4, 4).unwrap().0.px.as_slice());
        let swapped = frame(&[blue.clone(), red.clone()], 4, 4).unwrap().0;
        assert!(!Arc::ptr_eq(&a, &swapped));
        assert_eq!(frame(&layers, 2, 4).unwrap().0.width, 1);
        assert!(frame(&layers, 1, 4).is_none());
        let edited = frame(&[red, make([0., 1., 0., 1.])], 4, 4).unwrap().0;
        assert!(!Arc::ptr_eq(&a, &edited));
    }
}
